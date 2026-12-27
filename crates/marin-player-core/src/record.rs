//! Recording: copies the tuned channel's TS from the timeshift ring buffer to a `.ts` file, from
//! the keyframe of the frame on screen until the user stops or the stream ends.
//!
//! The copy follows the buffer on its own thread, so it shares the one stream the player already
//! receives. Mirakurun gives each tune one stream, and the buffer already holds every byte of it.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use marin_buffer::{AtEnd, RingBuffer, TsStream};
use marin_core::Pts90k;
use marin_guide::Millis;
use marin_source::{Program, ProgramId};

use crate::jst;

/// A recording in progress. Dropping it stops the copy and waits for the thread.
pub struct Recording {
    pub path: PathBuf,
    /// The programme on air when the recording started, for stopping at its end.
    pub program: Option<ProgramId>,
    started: Instant,
    /// Bytes in the file so far.
    written: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    /// What a stop means in the summary: the user's, or the programme's end.
    stopped_by: EndReason,
    thread: Option<JoinHandle<Result<Summary, String>>>,
}

#[derive(Debug)]
pub struct Summary {
    pub path: PathBuf,
    pub bytes: u64,
    /// Bytes the buffer overwrote before the copy read them.
    pub skipped: u64,
    pub ended: EndReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    Stopped,
    /// Stopped because the programme on air at the start ended.
    ProgramEnded,
    /// The writer closed: a channel change, or the server ended the stream.
    StreamEnded,
}

impl EndReason {
    fn label(self) -> &'static str {
        match self {
            EndReason::Stopped => "stopped",
            EndReason::ProgramEnded => "program-ended",
            EndReason::StreamEnded => "stream-ended",
        }
    }
}

impl Recording {
    /// Creates the file at `path`, or at `path` with ` (2)`, ` (3)`, ... before the extension when
    /// that name is taken, and starts copying the buffer from offset `at`.
    pub fn start(buffer: &RingBuffer, at: u64, path: PathBuf) -> Result<Self, String> {
        let stream = buffer.stream(at, AtEnd::Follow).map_err(|e| format!("buffer: {e}"))?;
        let (path, mut file) = create_unique(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let written = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (path, written, stop) = (path.clone(), written.clone(), stop.clone());
            std::thread::Builder::new()
                .name("marin-record".into())
                .spawn(move || {
                    let (skipped, ended) = copy(stream, &mut file, &stop, &written)?;
                    Ok(Summary { path, bytes: written.load(Ordering::Acquire), skipped, ended })
                })
                .map_err(|e| e.to_string())?
        };
        println!("record: start path={} at={at}", path.display());
        Ok(Recording { path, program: None, started: Instant::now(), written, stop, stopped_by: EndReason::Stopped, thread: Some(thread) })
    }

    /// A recording whose copy has already ended with `error`.
    #[cfg(test)]
    pub(crate) fn failed(error: &str) -> Self {
        let error = error.to_owned();
        let thread = std::thread::spawn(move || Err(error));
        while !thread.is_finished() {
            std::thread::yield_now();
        }
        Recording {
            path: PathBuf::from("failed.ts"),
            program: None,
            started: Instant::now(),
            written: Arc::default(),
            stop: Arc::default(),
            stopped_by: EndReason::Stopped,
            thread: Some(thread),
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn bytes(&self) -> u64 {
        self.written.load(Ordering::Acquire)
    }

    /// Asks the copy to end once it has caught up with the buffer. `is_finished` turns true soon
    /// after, without blocking the caller.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// `stop`, reported as the programme's end.
    pub fn stop_at_program_end(&mut self) {
        self.stopped_by = EndReason::ProgramEnded;
        self.stop();
    }

    pub fn is_stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Stops the copy and waits for it.
    pub fn finish(mut self) -> Result<Summary, String> {
        self.join()
    }

    fn join(&mut self) -> Result<Summary, String> {
        self.stop();
        let result = match self.thread.take() {
            Some(thread) => thread.join().unwrap_or_else(|_| Err("the record thread panicked".into())),
            None => Err("already finished".into()),
        };
        let stopped_by = self.stopped_by;
        let result = result.map(|s| Summary { ended: if s.ended == EndReason::Stopped { stopped_by } else { s.ended }, ..s });
        match &result {
            Ok(s) => println!("record: done path={} bytes={} skipped={} ended={}", s.path.display(), s.bytes, s.skipped, s.ended.label()),
            Err(e) => eprintln!("marin: record {}: {e}", self.path.display()),
        }
        result
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if self.thread.is_some() {
            let _ = self.join();
        }
    }
}

/// Copies `stream` into `out` until the stream ends or `stop` is set while it waits for data.
/// Each chunk goes straight to the file, so a crash loses at most one chunk. Returns the bytes
/// skipped where the buffer lapped the copy.
fn copy(mut stream: TsStream, out: &mut File, stop: &AtomicBool, written: &AtomicU64) -> Result<(u64, EndReason), String> {
    let position = stream.position();
    let mut read_to = position.load(Ordering::Acquire);
    let mut skipped = 0;
    let mut chunk = vec![0; 188 * 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return Ok((skipped, EndReason::StreamEnded)),
            Ok(n) => {
                out.write_all(&chunk[..n]).map_err(|e| format!("write: {e}"))?;
                written.fetch_add(n as u64, Ordering::Release);
                read_to = position.load(Ordering::Acquire);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                // Waiting at the live edge, or lapped: the stream jumped ahead to a keyframe.
                let now = position.load(Ordering::Acquire);
                skipped += now.saturating_sub(read_to);
                read_to = read_to.max(now);
                if stop.load(Ordering::Acquire) {
                    return Ok((skipped, EndReason::Stopped));
                }
            }
            Err(e) => return Err(format!("buffer: {e}")),
        }
    }
}

fn create_unique(path: &Path) -> io::Result<(PathBuf, File)> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    for n in 1..1000 {
        let candidate = if n == 1 { path.to_owned() } else { path.with_file_name(format!("{stem} ({n}){ext}")) };
        match OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Where a recording of what is on screen starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartPoint {
    pub offset: u64,
    /// Broadcast time of the first frame, when the stream carries a TOT.
    pub broadcast_ms: Option<Millis>,
}

/// The keyframe at or before the frame on screen (`shown`: its PTS and an offset it was read
/// before); with nothing shown, the newest keyframe; with no keyframe, the oldest byte held.
pub fn start_point(buffer: &RingBuffer, shown: Option<(Pts90k, u64)>) -> StartPoint {
    let oldest = buffer.retained().start;
    buffer.with_index(|index| {
        let key = match shown.and_then(|(pts, read)| index.locate(pts, read)) {
            Some(frame) => index.frames().rev().find(|f| f.keyframe && f.offset <= frame.offset),
            None => index.frames().rev().find(|f| f.keyframe),
        };
        match key {
            Some(key) => StartPoint { offset: key.offset, broadcast_ms: index.broadcast_time(key.pts).map(|t| t.as_millisecond()) },
            None => StartPoint { offset: oldest, broadcast_ms: None },
        }
    })
}

/// When `program` ends, if the guide knows. Mirakurun gives a programme whose end is not
/// decided yet a duration of 1 ms.
pub fn program_end(program: &Program) -> Option<Millis> {
    (program.duration > 1).then(|| program.end_at())
}

/// When a recording stops by itself: at its programme's end, if the option is on and the end is
/// known.
pub fn stop_at(enabled: bool, program_end: Option<Millis>) -> Option<Millis> {
    program_end.filter(|_| enabled)
}

pub fn should_stop(now: Millis, program_end: Option<Millis>, enabled: bool) -> bool {
    stop_at(enabled, program_end).is_some_and(|end| now >= end)
}

/// `2026-12-05 2134 <service> <program>.ts`, broadcast style, in JST.
pub fn file_name(start: Millis, service: Option<&str>, program: Option<&str>) -> String {
    let mut name = jst::file_stamp(start);
    for part in [service, program].into_iter().flatten().map(marin_capture::sanitize).filter(|p| !p.is_empty()) {
        name.push(' ');
        name.push_str(&part);
    }
    name + ".ts"
}

/// Builds the output path for a recording. When `by_series` is true, places the file in
/// `<dir>/<series>/`, choosing `series_hint` (e.g. enriched work), else `extract_series_title(program)`,
/// else `service`. A series name that sanitizes to nothing leaves the file directly in `dir`.
pub fn file_path(dir: &Path, by_series: bool, series_hint: Option<&str>, start: Millis, service: Option<&str>, program: Option<&str>) -> PathBuf {
    let name = file_name(start, service, program);
    let folder = by_series.then(|| series_folder(series_hint, service, program)).flatten();
    match folder {
        Some(folder) => dir.join(folder).join(name),
        None => dir.join(name),
    }
}

/// The first of `series_hint`, the programme's series title and `service` that is still a name
/// once made safe for the file system.
fn series_folder(series_hint: Option<&str>, service: Option<&str>, program: Option<&str>) -> Option<String> {
    let from_program = program.map(marin_core::title::extract_series_title);
    [series_hint, from_program.as_deref(), service].into_iter().flatten().map(marin_capture::sanitize).find(|s| !s.is_empty())
}

/// `~/Movies/marin` on macOS, `~/Videos/marin` elsewhere.
pub fn default_dir() -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default();
    PathBuf::from(home).join(if cfg!(target_os = "macos") { "Movies" } else { "Videos" }).join("marin")
}

/// `1.2 GB`, in powers of 1000 as Finder and Explorer show file sizes.
pub fn format_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{} KB", bytes.div_ceil(1000))
    }
}

/// `12:34`, or `1:02:03` past an hour.
pub fn elapsed_label(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use marin_buffer::Writer;
    use marin_ts::{TsEvent, TsParser};

    use super::*;

    const P: u64 = 188;

    fn fixture() -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
        std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}. Run scripts/make-fixture.sh first.", path.display()))
    }

    /// A scratch folder and a buffer that holds `packets` packets.
    fn setup(name: &str, packets: u64) -> (PathBuf, Writer, RingBuffer) {
        let dir = std::env::temp_dir().join(format!("marin-record-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (w, b) = marin_buffer::create(&dir.join("buf"), NonZeroU64::new(packets).unwrap()).unwrap();
        (dir, w, b)
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn recording_from_the_start_while_live_holds_exactly_the_appended_bytes_and_stops() {
        let ts = fixture();
        let (dir, mut w, buf) = setup("live", ts.len() as u64 / P + 1);
        let rec = Recording::start(&buf, 0, dir.join("live.ts")).unwrap();
        for chunk in ts.chunks(50_000) {
            w.append(chunk).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        wait_until("the copy to catch up", || rec.bytes() == ts.len() as u64);
        assert!(!rec.is_finished(), "a recording of a live stream runs until stopped");
        let summary = rec.finish().unwrap();
        assert_eq!(summary.ended, EndReason::Stopped);
        assert_eq!((summary.bytes, summary.skipped), (ts.len() as u64, 0));
        assert_eq!(std::fs::read(&summary.path).unwrap(), ts);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_from_a_keyframe_starts_with_the_pat_and_pmt_then_the_bytes_from_there() {
        let ts = fixture();
        let (dir, mut w, buf) = setup("mid", ts.len() as u64 / P + 1);
        ts.chunks(10_000).for_each(|c| w.append(c).unwrap());
        let key = buf.with_index(|idx| *idx.frames().filter(|f| f.keyframe).nth(3).unwrap());
        let rec = Recording::start(&buf, key.offset, dir.join("mid.ts")).unwrap();
        drop(w);
        wait_until("the stream to end", || rec.is_finished());
        let summary = rec.finish().unwrap();
        assert_eq!(summary.ended, EndReason::StreamEnded);

        let file = std::fs::read(&summary.path).unwrap();
        let tail = &ts[key.offset as usize..];
        assert!(file.len() > tail.len());
        let (prefix, rest) = file.split_at(file.len() - tail.len());
        assert_eq!(rest, tail);
        let mut events = Vec::new();
        TsParser::new().feed(prefix, &mut events);
        assert!(matches!(events.as_slice(), [TsEvent::Pat(_), TsEvent::Pmt(_)]), "{events:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closing_the_writer_ends_the_recording_with_every_byte() {
        let ts = fixture();
        let (dir, mut w, buf) = setup("ended", ts.len() as u64 / P + 1);
        let rec = Recording::start(&buf, 0, dir.join("ended.ts")).unwrap();
        ts.chunks(65_536).for_each(|c| w.append(c).unwrap());
        drop(w);
        wait_until("the stream to end", || rec.is_finished());
        let summary = rec.finish().unwrap();
        assert_eq!(summary.ended, EndReason::StreamEnded);
        assert_eq!(std::fs::read(&summary.path).unwrap(), ts);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let (dir, mut w, buf) = setup("taken", 1024);
        w.append(&[0x47; 188]).unwrap();
        let path = dir.join("2026-12-05 2134 局 番組.ts");
        std::fs::write(&path, b"keep").unwrap();
        let second = Recording::start(&buf, 0, path.clone()).unwrap();
        let third = Recording::start(&buf, 0, path.clone()).unwrap();
        assert_eq!(second.path, dir.join("2026-12-05 2134 局 番組 (2).ts"));
        assert_eq!(third.path, dir.join("2026-12-05 2134 局 番組 (3).ts"));
        assert_eq!(std::fs::read(&path).unwrap(), b"keep");
        drop((second, third));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn starts_at_the_keyframe_of_the_frame_on_screen() {
        let ts = fixture();
        let (dir, mut w, buf) = setup("start", ts.len() as u64 / P + 1);
        ts.chunks(10_000).for_each(|c| w.append(c).unwrap());
        let (keys, shown) = buf.with_index(|idx| {
            let keys: Vec<u64> = idx.frames().filter(|f| f.keyframe).map(|f| f.offset).collect();
            let shown = *idx.frames().rev().find(|f| !f.keyframe && f.offset > keys[2] && f.offset < keys[3]).unwrap();
            (keys, shown)
        });
        assert_eq!(start_point(&buf, Some((shown.pts, shown.offset + 1))).offset, keys[2]);
        assert_eq!(start_point(&buf, None).offset, *keys.last().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stop_at_the_programme_end_says_so_in_the_summary() {
        let (dir, mut w, buf) = setup("program-end", 1024);
        w.append(&[0x47; 188]).unwrap();
        let mut rec = Recording::start(&buf, 0, dir.join("p.ts")).unwrap();
        rec.stop_at_program_end();
        wait_until("the copy to stop", || rec.is_finished());
        let summary = rec.finish().unwrap();
        assert_eq!((summary.ended, summary.bytes), (EndReason::ProgramEnded, 188));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stops_at_the_programme_end_only_when_asked_and_known() {
        let end = 1_796_475_000_000;
        assert!(!should_stop(end - 1, Some(end), true));
        assert!(should_stop(end, Some(end), true));
        assert!(should_stop(end + 60_000, Some(end), true));
        assert!(!should_stop(end, Some(end), false));
        assert!(!should_stop(end, None, true));
        // The guide moved the end later: the same moment no longer stops.
        assert!(!should_stop(end, Some(end + 10 * 60_000), true));
        assert_eq!(stop_at(true, Some(end)), Some(end));
        assert_eq!(stop_at(false, Some(end)), None);
    }

    #[test]
    fn a_programme_with_an_undecided_end_has_no_end() {
        let program = |duration| -> Program {
            serde_json::from_value(serde_json::json!({
                "id": 3273601024_u64 * 100_000 + 1, "eventId": 1, "serviceId": 1024, "networkId": 32736,
                "startAt": 1_796_474_000_000_i64, "duration": duration, "isFree": true
            }))
            .unwrap()
        };
        assert_eq!(program_end(&program(1_800_000)), Some(1_796_474_000_000 + 1_800_000));
        assert_eq!(program_end(&program(1)), None);
    }

    #[test]
    fn names_are_broadcast_style_and_safe() {
        // 2026-12-05T12:34:00Z is 21:34 JST.
        let t = 1_796_474_040_000;
        assert_eq!(file_name(t, Some("NHK総合1・東京"), Some("ニュース/天気")), "2026-12-05 2134 NHK総合1・東京 ニュース_天気.ts");
        assert_eq!(file_name(t, None, Some("  ")), "2026-12-05 2134.ts");
    }

    #[test]
    fn by_series_paths_use_the_hint_then_the_series_title_then_the_service() {
        let t = 1_796_474_040_000;
        let dir = Path::new("/rec");
        let program = Some("[新]灯台守のマリン #03");
        let service = Some("NHK総合1・東京");
        assert_eq!(
            file_path(dir, true, Some("灯台守のマリン（第2期）"), t, service, program),
            dir.join("灯台守のマリン（第2期）").join("2026-12-05 2134 NHK総合1・東京 [新]灯台守のマリン #03.ts")
        );
        assert_eq!(file_path(dir, true, None, t, service, program), dir.join("灯台守のマリン").join("2026-12-05 2134 NHK総合1・東京 [新]灯台守のマリン #03.ts"));
        assert_eq!(file_path(dir, true, None, t, service, None), dir.join("NHK総合1・東京").join("2026-12-05 2134 NHK総合1・東京.ts"));
        // A blank hint is skipped rather than producing an empty folder.
        assert_eq!(file_path(dir, true, Some("  "), t, service, None), dir.join("NHK総合1・東京").join("2026-12-05 2134 NHK総合1・東京.ts"));
    }

    #[test]
    fn by_series_folders_are_sanitized_and_fall_back_to_the_folder_itself() {
        let t = 1_796_474_040_000;
        let dir = Path::new("/rec");
        assert_eq!(file_path(dir, true, Some("作品/映画:特別編"), t, None, None), dir.join("作品_映画_特別編").join("2026-12-05 2134.ts"));
        // Nothing usable to name a folder after: straight into `dir`.
        assert_eq!(file_path(dir, true, Some("..."), t, None, None), dir.join("2026-12-05 2134.ts"));
        assert_eq!(file_path(dir, true, None, t, None, None), dir.join("2026-12-05 2134.ts"));
    }

    #[test]
    fn without_by_series_the_file_goes_straight_into_the_folder() {
        let t = 1_796_474_040_000;
        let dir = Path::new("/rec");
        assert_eq!(
            file_path(dir, false, Some("灯台守のマリン"), t, Some("局"), Some("[新]灯台守のマリン #03")),
            dir.join(file_name(t, Some("局"), Some("[新]灯台守のマリン #03")))
        );
    }

    #[test]
    fn sizes_and_elapsed_read_plainly() {
        assert_eq!(format_size(1_234_000_000), "1.2 GB");
        assert_eq!(format_size(3_400_000), "3.4 MB");
        assert_eq!(format_size(1), "1 KB");
        assert_eq!(elapsed_label(Duration::from_secs(754)), "12:34");
        assert_eq!(elapsed_label(Duration::from_secs(3723)), "1:02:03");
    }
}
