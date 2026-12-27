//! What the player plays besides live TV: a local `.ts` file or a recorder's recording, each a
//! seekable source with its probe and chapters, and the UI-free rules for seeking in them
//! (playback position, chapter jumps, automatic CM skip).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use marin_core::Pts90k;
use marin_core::chapter::{self, Chapter, ChapterKind};
use marin_source::{HttpRangeReader, RecordedProgram, RecorderKind};
use marin_ts::seek::{FileTsSource, TsProbe, TsSource, probe_ts};

use crate::tune::{HttpRangeTsSource, Source};

/// "Previous chapter" goes back to the start of the current chapter after this much of it.
pub const PREV_CHAPTER_THRESHOLD_MS: u64 = 3000;

/// How far ahead of the player a recorder's recording is fetched: about 15 s of a 17 Mbps
/// broadcast, so opening one does not download half a timeshift buffer.
const REMOTE_READ_AHEAD: u64 = 32 << 20;

pub struct FilePlayback {
    pub path: PathBuf,
    pub source: Arc<dyn TsSource>,
    pub probe: TsProbe,
    pub chapters: Vec<Chapter>,
}

pub struct RecordedPlayback {
    pub program: RecordedProgram,
    pub source: Arc<dyn TsSource>,
    pub probe: TsProbe,
    pub chapters: Vec<Chapter>,
}

/// What the player window plays. The connected Mirakurun stays in `Marin::mirakurun` while a
/// recording plays, so the guide and the channel drawer keep working.
#[derive(Clone, Default)]
pub enum PlaybackOrigin {
    #[default]
    Live,
    File(Arc<FilePlayback>),
    Recorded(Arc<RecordedPlayback>),
}

impl PlaybackOrigin {
    pub fn is_live(&self) -> bool {
        matches!(self, PlaybackOrigin::Live)
    }

    fn seekable(&self) -> Option<(&Arc<dyn TsSource>, &TsProbe, &[Chapter])> {
        match self {
            PlaybackOrigin::Live => None,
            PlaybackOrigin::File(f) => Some((&f.source, &f.probe, &f.chapters)),
            PlaybackOrigin::Recorded(r) => Some((&r.source, &r.probe, &r.chapters)),
        }
    }

    pub fn source(&self) -> Option<&Arc<dyn TsSource>> {
        self.seekable().map(|(s, _, _)| s)
    }

    pub fn probe(&self) -> Option<&TsProbe> {
        self.seekable().map(|(_, p, _)| p)
    }

    pub fn chapters(&self) -> &[Chapter] {
        self.seekable().map_or(&[], |(_, _, c)| c)
    }

    pub fn duration_ms(&self) -> Option<u64> {
        self.probe().map(|p| p.duration_ms)
    }

    /// Recorded in capture metadata: the file's path or the recording's URL.
    pub fn describe(&self) -> Option<String> {
        match self {
            PlaybackOrigin::Live => None,
            PlaybackOrigin::File(f) => Some(f.path.display().to_string()),
            PlaybackOrigin::Recorded(r) => Some(r.program.stream_url.clone()),
        }
    }

    /// The source to start a buffer from: at the start, or at a seek target.
    pub fn seekable_source(&self, start_offset: u64, start_psi: Vec<u8>, start_ms: u64) -> Option<Source> {
        let source = self.source()?.clone();
        let max_ahead = matches!(self, PlaybackOrigin::Recorded(_)).then_some(REMOTE_READ_AHEAD);
        Some(Source::Seekable { source, describe: self.describe()?, max_ahead, start_offset, start_psi, start_ms })
    }

    /// The same recording with `chapters` in place of the ones it opened with, such as chapters
    /// a plugin supplied. Live TV has none and stays as it is.
    pub fn with_chapters(&self, chapters: Vec<Chapter>) -> PlaybackOrigin {
        match self {
            PlaybackOrigin::Live => PlaybackOrigin::Live,
            PlaybackOrigin::File(f) => PlaybackOrigin::File(Arc::new(FilePlayback { path: f.path.clone(), source: f.source.clone(), probe: f.probe.clone(), chapters })),
            PlaybackOrigin::Recorded(r) => {
                PlaybackOrigin::Recorded(Arc::new(RecordedPlayback { program: r.program.clone(), source: r.source.clone(), probe: r.probe.clone(), chapters }))
            }
        }
    }

    pub fn has_commercials(&self) -> bool {
        self.chapters().iter().any(|c| c.kind == ChapterKind::Commercial)
    }
}

/// Opens, probes and reads the sidecar chapters of a local recording. Blocks: call it off the
/// main thread.
pub fn open_file(path: &Path) -> Result<FilePlayback, String> {
    let source: Arc<dyn TsSource> = Arc::new(FileTsSource::open(path).map_err(|e| format!("{}: {e}", path.display()))?);
    let probe = probe_ts(&*source).map_err(|e| format!("{}: {e}", path.display()))?;
    let chapters = chapter::load_sidecar_chapters(path, (probe.duration_ms > 0).then_some(probe.duration_ms));
    Ok(FilePlayback { path: path.to_owned(), source, probe, chapters })
}

/// Opens a recorder's recording over HTTP ranges and probes it. The recorder's duration stands in
/// when the probe finds none. Blocks: call it off the main thread.
pub fn open_recorded(program: RecordedProgram, reader: Result<HttpRangeReader, String>) -> Result<RecordedPlayback, String> {
    if program.stream_url.is_empty() {
        return Err("録画ファイルがありません".into());
    }
    if !program.is_mpeg_ts {
        return Err("MPEG-TS 以外の録画は再生できません".into());
    }
    let source: Arc<dyn TsSource> = Arc::new(HttpRangeTsSource(Arc::new(reader?)));
    let mut probe = probe_ts(&*source).map_err(|e| e.to_string())?;
    if probe.duration_ms == 0 {
        probe.duration_ms = program.duration_ms;
    }
    let chapters = program.chapters.clone();
    Ok(RecordedPlayback { program, source, probe, chapters })
}

/// Whether a dropped path is an MPEG-TS recording (`.ts` / `.m2ts`, any case).
pub fn is_ts_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ts") || e.eq_ignore_ascii_case("m2ts"))
}

/// Milliseconds of `elapsed` 90 kHz ticks.
pub fn ticks_to_ms(ticks: i64) -> u64 {
    (ticks.max(0) as u64).saturating_mul(1000) / Pts90k::HZ
}

/// 90 kHz ticks of `ms`.
pub fn ms_to_ticks(ms: u64) -> i64 {
    i64::try_from(ms.saturating_mul(Pts90k::HZ) / 1000).unwrap_or(i64::MAX)
}

/// The position after a relative seek of `delta_secs`, kept inside the recording.
pub fn relative_target(pos_ms: u64, delta_secs: i64, duration_ms: u64) -> u64 {
    (pos_ms as i64).saturating_add(delta_secs.saturating_mul(1000)).max(0).min(duration_ms as i64) as u64
}

/// Whether `target_ms` is already in the buffer, whose frames span `[oldest_ms, newest_ms]` of the
/// recording, so the seek can open a playhead on it instead of re-reading the source.
pub fn in_buffer(target_ms: u64, oldest_ms: u64, newest_ms: u64) -> bool {
    oldest_ms <= target_ms && target_ms <= newest_ms
}

/// Where "previous chapter" and "next chapter" go from `pos_ms`.
pub fn chapter_jump(chapters: &[Chapter], pos_ms: u64, forward: bool) -> Option<&Chapter> {
    if forward { chapter::next_chapter(chapters, pos_ms) } else { chapter::prev_chapter(chapters, pos_ms, PREV_CHAPTER_THRESHOLD_MS) }
}

/// Automatic CM skip: the position to jump to when `pos_ms` is in a CM chapter not skipped yet.
///
/// `skipped` holds the start of the CM chapter last skipped. A skip lands on the keyframe at or
/// before the CM's end, which can still be inside the CM, so the same CM is not skipped twice;
/// leaving it (or a manual seek, which clears `skipped`) re-arms the skip.
pub fn auto_cm_skip(chapters: &[Chapter], pos_ms: u64, skipped: &mut Option<u64>) -> Option<u64> {
    let cm_start = chapter::current_chapter_index(chapters, pos_ms).map(|i| &chapters[i]).filter(|c| c.kind == ChapterKind::Commercial).map(|c| c.start_ms);
    let Some(start) = cm_start else {
        *skipped = None;
        return None;
    };
    if *skipped == Some(start) {
        return None;
    }
    let target = chapter::commercial_skip_target(chapters, pos_ms)?;
    *skipped = Some(start);
    Some(target)
}

/// The recorder a recording came from, as its badge shows it.
pub fn backend_label(kind: RecorderKind) -> &'static str {
    match kind {
        RecorderKind::EpgStation => "EPGStation",
        RecorderKind::KonomiTv => "KonomiTV",
        RecorderKind::None => "録画サーバー",
    }
}

/// `12:34` or `1:02:03`.
pub fn clock_label(ms: u64) -> String {
    let secs = ms / 1000;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(start_ms: u64, end_ms: u64, kind: ChapterKind) -> Chapter {
        Chapter { start_ms, end_ms: Some(end_ms), title: format!("{start_ms}"), kind }
    }

    fn sample() -> Vec<Chapter> {
        vec![
            ch(0, 60_000, ChapterKind::Main),
            ch(60_000, 90_000, ChapterKind::Commercial),
            ch(90_000, 600_000, ChapterKind::Main),
            ch(600_000, 660_000, ChapterKind::Commercial),
            ch(660_000, 900_000, ChapterKind::Main),
        ]
    }

    #[test]
    fn ts_paths_are_detected_case_insensitively() {
        assert!(is_ts_path(Path::new("/rec/a.ts")));
        assert!(is_ts_path(Path::new("/rec/A.TS")));
        assert!(is_ts_path(Path::new("b.m2ts")));
        assert!(is_ts_path(Path::new("b.M2TS")));
        assert!(!is_ts_path(Path::new("plugin.zip")));
        assert!(!is_ts_path(Path::new("ts")));
        assert!(!is_ts_path(Path::new("movie.mp4")));
        assert!(!is_ts_path(Path::new("a.ts.chapters.txt")));
    }

    #[test]
    fn ticks_and_ms_convert_at_90_khz() {
        assert_eq!(ticks_to_ms(90_000), 1000);
        assert_eq!(ticks_to_ms(45), 0);
        assert_eq!(ticks_to_ms(-90_000), 0);
        assert_eq!(ms_to_ticks(1500), 135_000);
        assert_eq!(ticks_to_ms(ms_to_ticks(123_456)), 123_456);
    }

    #[test]
    fn relative_targets_stay_inside_the_recording() {
        assert_eq!(relative_target(10_000, -30, 100_000), 0);
        assert_eq!(relative_target(10_000, 30, 100_000), 40_000);
        assert_eq!(relative_target(90_000, 30, 100_000), 100_000);
    }

    #[test]
    fn buffer_span_is_inclusive() {
        assert!(in_buffer(5_000, 5_000, 9_000));
        assert!(in_buffer(9_000, 5_000, 9_000));
        assert!(!in_buffer(4_999, 5_000, 9_000));
        assert!(!in_buffer(9_001, 5_000, 9_000));
    }

    #[test]
    fn chapter_jumps_pick_the_seek_position() {
        let c = sample();
        assert_eq!(chapter_jump(&c, 10_000, true).map(|c| c.start_ms), Some(60_000));
        // Right after landing on a chapter, "next" goes to the one after it.
        assert_eq!(chapter_jump(&c, 60_100, true).map(|c| c.start_ms), Some(90_000));
        assert_eq!(chapter_jump(&c, 800_000, true), None);
        // More than 3 s into a chapter: back to its start; less: to the previous chapter.
        assert_eq!(chapter_jump(&c, 95_000, false).map(|c| c.start_ms), Some(90_000));
        assert_eq!(chapter_jump(&c, 91_000, false).map(|c| c.start_ms), Some(60_000));
        assert_eq!(chapter_jump(&c, 1_000, false).map(|c| c.start_ms), Some(0));
    }

    #[test]
    fn auto_cm_skip_skips_each_cm_once_until_left() {
        let c = sample();
        let mut skipped = None;
        assert_eq!(auto_cm_skip(&c, 30_000, &mut skipped), None);
        assert_eq!(skipped, None);
        // Entering the CM jumps to its end.
        assert_eq!(auto_cm_skip(&c, 60_200, &mut skipped), Some(90_000));
        assert_eq!(skipped, Some(60_000));
        // The keyframe the skip landed on is still inside the CM: no second skip.
        assert_eq!(auto_cm_skip(&c, 89_000, &mut skipped), None);
        // Leaving the CM re-arms the skip.
        assert_eq!(auto_cm_skip(&c, 90_500, &mut skipped), None);
        assert_eq!(skipped, None);
        // The next CM skips too.
        assert_eq!(auto_cm_skip(&c, 601_000, &mut skipped), Some(660_000));
        assert_eq!(skipped, Some(600_000));
    }

    #[test]
    fn auto_cm_skip_ignores_a_cm_about_to_end() {
        let c = sample();
        let mut skipped = None;
        assert_eq!(auto_cm_skip(&c, 89_800, &mut skipped), None);
        assert_eq!(skipped, None);
    }

    fn fixture_path() -> PathBuf {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
        assert!(path.exists(), "{}: missing. Run scripts/make-fixture.sh first.", path.display());
        path
    }

    /// Waits until the buffer has indexed frames, and returns their `elapsed` span.
    fn indexed_span(tuned: &crate::tune::Tuned<()>) -> (i64, i64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(span) = tuned.buffer.with_index(|i| i.elapsed_span()) {
                return span;
            }
            assert!(std::time::Instant::now() < deadline, "no frame indexed");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn a_file_plays_through_the_buffer_from_its_start_and_from_a_seek_point() {
        let path = fixture_path();
        let file = open_file(&path).unwrap();
        assert!(file.probe.duration_ms > 9_000, "{}", file.probe.duration_ms);
        let origin = PlaybackOrigin::File(Arc::new(file));
        assert_eq!(origin.describe().as_deref(), Some(path.display().to_string().as_str()));
        let dir = std::env::temp_dir().join(format!("marin-playback-test-{}", std::process::id()));
        let selection = marin_media::Selection::default();

        let start = match crate::tune::Tuned::start(origin.seekable_source(0, Vec::new(), 0).unwrap(), 8 << 20, dir.clone(), selection, |_| ()) {
            Ok(tuned) => tuned,
            Err(e) if e.contains("audio output:") => {
                eprintln!("skipping playback test (no audio device: {e})");
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            Err(e) => panic!("Tuned::start failed: {e}"),
        };
        assert!(!start.live);
        assert_eq!(start.base_elapsed_ms, 0);
        assert_eq!(indexed_span(&start).0, 0);
        drop(start);

        let (source, probe) = (origin.source().unwrap().clone(), origin.probe().unwrap().clone());
        let target = marin_ts::seek::seek_keyframe(&*source, &probe, 6_000).unwrap();
        assert!(target.actual_ms <= 6_000 && target.actual_ms > 3_000, "{}", target.actual_ms);
        let seeked = match crate::tune::Tuned::start(origin.seekable_source(target.byte_offset, target.psi_packets.clone(), target.actual_ms).unwrap(), 8 << 20, dir.clone(), selection, |_| ()) {
            Ok(tuned) => tuned,
            Err(e) if e.contains("audio output:") => {
                eprintln!("skipping playback test (no audio device: {e})");
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            Err(e) => panic!("Tuned::start failed after seek: {e}"),
        };
        assert_eq!(seeked.base_elapsed_ms, target.actual_ms);
        let (oldest, newest) = indexed_span(&seeked);
        assert_eq!(oldest, 0);
        // The buffer holds the rest of the recording after the seek point, not its start.
        assert!(seeked.base_elapsed_ms + ticks_to_ms(newest) <= probe.duration_ms + 100);
        drop(seeked);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_recorders_recording_limits_its_read_ahead() {
        let file = open_file(&fixture_path()).unwrap();
        let program = RecordedProgram {
            id: "1".into(),
            title: "灯台守のマリン #03".into(),
            series_title: String::new(),
            episode: None,
            description: None,
            extended: None,
            channel_name: None,
            start_at: 0,
            duration_ms: 0,
            size_bytes: None,
            stream_url: "http://recorder/1".into(),
            is_mpeg_ts: true,
            thumbnail_url: None,
            chapters: Vec::new(),
            backend: RecorderKind::EpgStation,
        };
        let recorded = RecordedPlayback { program, source: file.source.clone(), probe: file.probe.clone(), chapters: Vec::new() };
        let max_ahead = |origin: PlaybackOrigin| match origin.seekable_source(0, Vec::new(), 0) {
            Some(Source::Seekable { max_ahead, .. }) => max_ahead,
            _ => panic!("not seekable"),
        };
        assert_eq!(max_ahead(PlaybackOrigin::File(Arc::new(file))), None);
        assert_eq!(max_ahead(PlaybackOrigin::Recorded(Arc::new(recorded))), Some(REMOTE_READ_AHEAD));
    }

    #[test]
    fn clock_labels() {
        assert_eq!(clock_label(0), "0:00");
        assert_eq!(clock_label(754_000), "12:34");
        assert_eq!(clock_label(3_723_000), "1:02:03");
    }
}
