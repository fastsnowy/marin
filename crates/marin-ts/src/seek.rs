//! Random access into a whole MPEG-TS recording: its duration from a read of the head and the
//! tail, and the keyframe to open at for a time, without reading the file from the start.
//!
//! Offsets in [`SeekTarget`] are offsets in the [`TsSource`]. A player that opens the source at
//! [`SeekTarget::byte_offset`] puts [`SeekTarget::psi_packets`] in front of the bytes it reads, so
//! its parser and demuxer know the PIDs before the keyframe arrives.

use std::fs::File;
use std::io;
use std::path::Path;

use marin_core::Pts90k;

use crate::packet::{PACKET_LEN, SYNC_BYTE};
use crate::{Pid, Pmt, TsEvent, TsParser};

/// A TS that can be read at any offset, such as a file or an HTTP resource read with Range
/// requests.
pub trait TsSource: Send + Sync {
    fn len(&self) -> u64;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Reads up to `buf.len()` bytes at `offset`. `Ok(0)` means `offset` is at or past the end.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
}

/// A recording on disk, read with positional reads so one handle serves any number of threads.
pub struct FileTsSource {
    file: File,
    len: u64,
}

impl FileTsSource {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self { file, len })
    }
}

impl TsSource for FileTsSource {
    fn len(&self) -> u64 {
        self.len
    }

    #[cfg(unix)]
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        std::os::unix::fs::FileExt::read_at(&self.file, buf, offset)
    }

    #[cfg(windows)]
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        std::os::windows::fs::FileExt::seek_read(&self.file, buf, offset)
    }
}

/// A TS held in memory.
pub struct SliceTsSource(pub Vec<u8>);

impl TsSource for SliceTsSource {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let Ok(start) = usize::try_from(offset) else {
            return Ok(0);
        };
        let rest = self.0.get(start..).unwrap_or_default();
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
}

#[derive(Debug, Clone)]
pub struct TsProbe {
    pub total_bytes: u64,
    /// The earliest PTS of the main stream (video, else the first audio) near the start.
    pub start_pts: Pts90k,
    /// The latest PTS of the main stream near the end.
    pub end_pts: Pts90k,
    pub duration_ms: u64,
    /// The first PAT and PMT as TS packets ([`TsParser::psi_packets`]); empty if the head has none.
    pub initial_psi: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct SeekTarget {
    /// Offset in the source of the first TS packet of the keyframe's PES.
    pub byte_offset: u64,
    /// The keyframe's time after [`TsProbe::start_pts`].
    pub actual_ms: u64,
    /// PAT and PMT in effect at the keyframe, to put in front of the bytes from `byte_offset`.
    pub psi_packets: Vec<u8>,
}

/// How much of the source each step reads.
#[derive(Clone, Copy, Debug)]
struct Windows {
    head: u64,
    tail: u64,
    /// Read at each step of the search.
    probe: u64,
    /// Read back from the frame the search found, to reach the keyframe before it. Doubled up to
    /// [`WIDEN_STEPS`] times while no keyframe turns up.
    keyframe_back: u64,
}

const MIB: u64 = 1 << 20;

const DEFAULT_WINDOWS: Windows = Windows {
    head: 4 * MIB,
    tail: 4 * MIB,
    probe: MIB,
    keyframe_back: 2 * MIB,
};

const SEARCH_STEPS: usize = 6;
const WIDEN_STEPS: usize = 4;
/// PTS within this of the first (last) one may still be earlier (later) in presentation order:
/// B pictures follow the picture they are shown before.
const REORDER_TICKS: i64 = Pts90k::HZ as i64;

/// The first offset in `buf` where a packet starts, confirmed by sync bytes at each of the next
/// two packet strides that `buf` reaches.
pub fn find_ts_sync(buf: &[u8]) -> Option<usize> {
    (0..buf.len()).find(|&i| {
        (0..3)
            .map(|k| i + k * PACKET_LEN)
            .take_while(|&at| at < buf.len())
            .all(|at| buf[at] == SYNC_BYTE)
    })
}

/// Duration and opening tables of `source`, from at most 4 MiB at each end.
pub fn probe_ts(source: &dyn TsSource) -> io::Result<TsProbe> {
    probe_with(source, &DEFAULT_WINDOWS)
}

/// The latest keyframe at or before `target_ms` after the start, found with a few reads.
pub fn seek_keyframe(
    source: &dyn TsSource,
    probe: &TsProbe,
    target_ms: u64,
) -> io::Result<SeekTarget> {
    seek_with(source, probe, target_ms, &DEFAULT_WINDOWS)
}

fn probe_with(source: &dyn TsSource, windows: &Windows) -> io::Result<TsProbe> {
    let total_bytes = source.len();
    let head = scan(source, 0, windows.head, &[])?;
    let initial_psi = head
        .psi
        .first()
        .map(|(_, psi)| psi.clone())
        .unwrap_or_default();
    let first = head.frames.first().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "no timestamped video or audio at the start of the stream",
        )
    })?;
    let start_pts = head
        .frames
        .iter()
        .map(|f| f.pts)
        .filter(|p| p.since(first.pts).abs() <= REORDER_TICKS)
        .min_by_key(|p| p.since(first.pts))
        .unwrap_or(first.pts);

    let tail_start = total_bytes.saturating_sub(windows.tail);
    let tail = if tail_start == 0 && windows.head >= total_bytes {
        head
    } else {
        let tail = scan(source, tail_start, windows.tail, &initial_psi)?;
        if tail.frames.is_empty() { head } else { tail }
    };
    let last = tail.frames.last().map_or(start_pts, |f| f.pts);
    let end_pts = tail
        .frames
        .iter()
        .map(|f| f.pts)
        .filter(|p| p.since(last).abs() <= REORDER_TICKS)
        .max_by_key(|p| p.since(last))
        .unwrap_or(last);

    let mut span = end_pts.since(start_pts);
    // More than half the 33-bit range apart reads as negative; a few frames negative is reorder.
    if span < -REORDER_TICKS {
        span += 1 << Pts90k::BITS;
    }
    Ok(TsProbe {
        total_bytes,
        start_pts,
        end_pts,
        duration_ms: ticks_to_ms(span),
        initial_psi,
    })
}

fn seek_with(
    source: &dyn TsSource,
    probe: &TsProbe,
    target_ms: u64,
    windows: &Windows,
) -> io::Result<SeekTarget> {
    let at_start = SeekTarget {
        byte_offset: 0,
        actual_ms: 0,
        psi_packets: probe.initial_psi.clone(),
    };
    if target_ms == 0 || probe.duration_ms == 0 {
        return Ok(at_start);
    }
    let target_ms = target_ms.min(probe.duration_ms);
    let ms = |f: &Frame| elapsed_ms(probe, f.pts);

    // Narrow [lo, hi] to a frame at or before the target and one after it, guessing by bitrate.
    let (mut lo, mut lo_ms) = (0, 0);
    let (mut hi, mut hi_ms) = (probe.total_bytes, probe.duration_ms);
    let mut span = windows.probe;
    for _ in 0..SEARCH_STEPS {
        if hi.saturating_sub(lo) <= span || hi_ms <= lo_ms {
            break;
        }
        let guess = lo + mul_div(hi - lo, target_ms.saturating_sub(lo_ms), hi_ms - lo_ms);
        let start = guess.saturating_sub(span / 2).clamp(lo, hi);
        let window = scan(source, start, span, &probe.initial_psi)?;
        if window.frames.is_empty() {
            // One large picture can outlast the window: read more at the next step.
            span *= 2;
            continue;
        }
        let before = window.frames.iter().rfind(|f| ms(f) <= target_ms);
        let after = window.frames.iter().find(|f| ms(f) > target_ms);
        if let Some(f) = before {
            (lo, lo_ms) = (f.offset, ms(f));
        }
        if let Some(f) = after {
            (hi, hi_ms) = (f.offset, ms(f));
        }
        if before.is_some() && after.is_some() {
            break;
        }
    }

    // Read back from the found frame for the keyframe that opens its group of pictures.
    let end = (lo + span).min(probe.total_bytes);
    let mut back = windows.keyframe_back;
    for step in 0..=WIDEN_STEPS {
        let start = lo.saturating_sub(back);
        let last_try = start == 0 || step == WIDEN_STEPS;
        let window = scan(source, start, end - start, &probe.initial_psi)?;
        let keyframes = || window.frames.iter().filter(|f| f.keyframe);
        // None at or before the target even in the widest window: the earliest one after it.
        let found = keyframes()
            .rfind(|f| ms(f) <= target_ms)
            .or_else(|| keyframes().next().filter(|_| last_try));
        if let Some(key) = found {
            let psi_packets = window
                .psi
                .iter()
                .rfind(|(at, _)| *at < key.offset)
                .map_or_else(|| probe.initial_psi.clone(), |(_, psi)| psi.clone());
            return Ok(SeekTarget {
                byte_offset: key.offset,
                actual_ms: ms(key),
                psi_packets,
            });
        }
        if last_try {
            break;
        }
        back *= 2;
    }
    Ok(at_start)
}

/// One PES start on the main stream.
#[derive(Clone, Copy, Debug)]
struct Frame {
    offset: u64,
    pts: Pts90k,
    keyframe: bool,
}

#[derive(Default)]
struct Window {
    frames: Vec<Frame>,
    /// The PAT and PMT as TS packets each time they changed, with the source offset of the packet
    /// that changed them. Tables equal to the seeded ones are not listed.
    psi: Vec<(u64, Vec<u8>)>,
}

/// Parses `len` bytes of `source` at `start` from the first packet boundary, after `seed_psi` so
/// the PIDs are known from the first packet.
fn scan(source: &dyn TsSource, start: u64, len: u64, seed_psi: &[u8]) -> io::Result<Window> {
    let buf = read_window(source, start, len)?;
    let mut window = Window::default();
    let Some(sync) = find_ts_sync(&buf) else {
        return Ok(window);
    };
    let base = start + sync as u64;
    let seeded = seed_psi.len() as u64;
    let mut parser = TsParser::new();
    let mut events = Vec::new();
    let mut main = None;
    parser.feed(seed_psi, &mut events);
    for e in events.drain(..) {
        if let TsEvent::Pmt(pmt) = e {
            main = main_stream(&pmt);
        }
    }
    // One packet at a time, so a table change is pinned to its packet.
    for (i, packet) in buf[sync..].chunks(PACKET_LEN).enumerate() {
        parser.feed(packet, &mut events);
        let mut psi_changed = false;
        for e in events.drain(..) {
            match e {
                TsEvent::Pat(_) => psi_changed = true,
                TsEvent::Pmt(pmt) => {
                    main = main_stream(&pmt);
                    psi_changed = true;
                }
                TsEvent::Pes(pes) => {
                    if let (Some((pid, every_pes)), Some(pts)) = (main, pes.pts)
                        && pes.pid == pid
                    {
                        window.frames.push(Frame {
                            offset: base + (pes.offset - seeded),
                            pts,
                            keyframe: pes.random_access || every_pes,
                        });
                    }
                }
                TsEvent::Tot(_) => {}
            }
        }
        if psi_changed {
            let psi = parser.psi_packets();
            if !psi.is_empty() {
                window.psi.push((base + (i * PACKET_LEN) as u64, psi));
            }
        }
    }
    Ok(window)
}

/// The stream whose PES starts mark time: the video, else the first audio, on which any frame
/// can start decoding.
fn main_stream(pmt: &Pmt) -> Option<(Pid, bool)> {
    pmt.video_pid()
        .map(|pid| (pid, false))
        .or_else(|| pmt.audio_pids().first().map(|&pid| (pid, true)))
}

fn read_window(source: &dyn TsSource, start: u64, len: u64) -> io::Result<Vec<u8>> {
    let len = len.min(source.len().saturating_sub(start));
    let mut buf = vec![0; usize::try_from(len).map_err(io::Error::other)?];
    let mut filled = 0;
    while filled < buf.len() {
        match source.read_at(start + filled as u64, &mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    buf.truncate(filled);
    Ok(buf)
}

/// Milliseconds from the probe's start to `pts`, 0 for a PTS before the start. Counts forward
/// across the wrap, so it holds for recordings up to the whole 26.5-hour PTS range.
pub fn elapsed_ms(probe: &TsProbe, pts: Pts90k) -> u64 {
    let ahead = pts.ticks().wrapping_sub(probe.start_pts.ticks()) & Pts90k::MASK;
    let span = probe.duration_ms * Pts90k::HZ / 1000 + Pts90k::HZ;
    if ahead > span {
        // Behind the start: a B picture shown before the first picture read.
        return 0;
    }
    ticks_to_ms(ahead as i64)
}

fn ticks_to_ms(ticks: i64) -> u64 {
    ticks.max(0) as u64 * 1000 / Pts90k::HZ
}

fn mul_div(a: u64, b: u64, c: u64) -> u64 {
    (u128::from(a) * u128::from(b) / u128::from(c.max(1))) as u64
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use super::*;

    struct Counting {
        inner: SliceTsSource,
        read: AtomicU64,
    }

    impl TsSource for Counting {
        fn len(&self) -> u64 {
            self.inner.len()
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.inner.read_at(offset, buf)?;
            self.read.fetch_add(n as u64, Relaxed);
            Ok(n)
        }
    }

    fn fixture() -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
        std::fs::read(&path).unwrap_or_else(|e| {
            panic!(
                "{}: {e}. Run scripts/make-fixture.sh first.",
                path.display()
            )
        })
    }

    /// Small enough that the 3 MB fixture needs a real search.
    const SMALL: Windows = Windows {
        head: 256 * 1024,
        tail: 256 * 1024,
        probe: 64 * 1024,
        keyframe_back: 128 * 1024,
    };

    /// Every keyframe of the fixture as (offset, ms after the start), from a parse of all of it.
    fn keyframes(ts: &[u8], probe: &TsProbe) -> Vec<(u64, u64)> {
        let mut events = Vec::new();
        TsParser::new().feed(ts, &mut events);
        let video = events.iter().find_map(|e| match e {
            TsEvent::Pmt(pmt) => pmt.video_pid(),
            _ => None,
        });
        events
            .iter()
            .filter_map(|e| match e {
                TsEvent::Pes(p) if Some(p.pid) == video && p.random_access => {
                    Some((p.offset, elapsed_ms(probe, p.pts?)))
                }
                _ => None,
            })
            .collect()
    }

    fn check_every_target(windows: &Windows) -> u64 {
        let ts = fixture();
        let source = Counting {
            inner: SliceTsSource(ts.clone()),
            read: AtomicU64::new(0),
        };
        let probe = probe_with(&source, windows).unwrap();
        let expected = keyframes(&ts, &probe);
        assert!(expected.len() > 10);
        let mut most = 0;
        for target in (0..=probe.duration_ms).step_by(97) {
            source.read.store(0, Relaxed);
            let seek = seek_with(&source, &probe, target, windows).unwrap();
            most = most.max(source.read.load(Relaxed));
            // Target 0 opens at the very start, tables and all.
            let want = if target == 0 {
                &(0, 0)
            } else {
                expected.iter().rfind(|k| k.1 <= target).unwrap()
            };
            assert_eq!(
                (seek.byte_offset, seek.actual_ms),
                *want,
                "target {target} ms"
            );
        }
        most
    }

    #[test]
    fn finds_the_keyframe_a_full_parse_finds() {
        check_every_target(&DEFAULT_WINDOWS);
    }

    #[test]
    fn small_windows_search_instead_of_reading_everything() {
        let len = fixture().len() as u64;
        let most = check_every_target(&SMALL);
        assert!(
            most < len / 2,
            "a seek read {most} of {len} bytes; the search should read far less"
        );
    }

    #[test]
    fn small_windows_probe_matches_the_whole_file_probe() {
        let source = SliceTsSource(fixture());
        let whole = probe_with(&source, &DEFAULT_WINDOWS).unwrap();
        let small = probe_with(&source, &SMALL).unwrap();
        assert_eq!(small.start_pts, whole.start_pts);
        assert_eq!(small.end_pts, whole.end_pts);
        assert_eq!(small.initial_psi, whole.initial_psi);
    }

    #[test]
    fn elapsed_counts_across_the_wrap_and_clamps_before_the_start() {
        let start = Pts90k::new(Pts90k::MASK - 90_000);
        let probe = TsProbe {
            total_bytes: 0,
            start_pts: start,
            end_pts: start.add_ticks(20 * 3600 * 90_000),
            duration_ms: 20 * 3600 * 1000,
            initial_psi: Vec::new(),
        };
        assert_eq!(
            elapsed_ms(&probe, start.add_ticks(15 * 3600 * 90_000)),
            15 * 3600 * 1000
        );
        assert_eq!(elapsed_ms(&probe, start.add_ticks(-3003)), 0);
    }
}
