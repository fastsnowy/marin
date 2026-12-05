//! Checks against fixtures/sample.ts (scripts/make-fixture.sh), with ffprobe as the reference.

use std::path::PathBuf;
use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use marin_core::Pts90k;
use marin_ts::{PACKET_LEN, Pes, Pid, StreamIndex, TsEvent, TsParser, fixture::inject_tot};

const FRAME_TICKS: i64 = 3003;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts")
}

fn fixture() -> Vec<u8> {
    let path = fixture_path();
    std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "{}: {e}. Run scripts/make-fixture.sh first.",
            path.display()
        )
    })
}

/// The first value ffprobe prints. It lists each stream twice: under its program and on its own.
fn ffprobe_value<T: std::str::FromStr>(args: &[&str]) -> T {
    let out = ffprobe(args);
    let line = out
        .lines()
        .map(|l| l.trim().trim_end_matches(','))
        .find(|l| !l.is_empty())
        .expect("ffprobe printed a value");
    line.parse()
        .unwrap_or_else(|_| panic!("unexpected ffprobe output {line:?}"))
}

fn ffprobe(args: &[&str]) -> String {
    let out = Command::new("ffprobe")
        .args(["-v", "error"])
        .args(args)
        .arg(fixture_path())
        .output()
        .expect("ffprobe must be on PATH");
    assert!(
        out.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn parse(ts: &[u8]) -> Vec<TsEvent> {
    let mut events = Vec::new();
    TsParser::new().feed(ts, &mut events);
    events
}

fn index(events: &[TsEvent]) -> StreamIndex {
    let mut index = StreamIndex::new();
    events.iter().for_each(|e| index.push(e));
    index
}

fn video_pes(events: &[TsEvent]) -> Vec<Pes> {
    events
        .iter()
        .filter_map(|e| match e {
            TsEvent::Pes(p) if p.pid == Pid::new(0x100) => Some(*p),
            _ => None,
        })
        .collect()
}

fn first_frame_time() -> Timestamp {
    "2026-12-05T21:00:00.25+09:00".parse().unwrap()
}

/// The fixture with a TOT each second, its first picture shown at `first_frame_time()`.
fn with_tot(ts: &[u8]) -> (Vec<u8>, Pts90k) {
    let pts0 = video_pes(&parse(ts))[0].pts.unwrap();
    (inject_tot(ts, pts0, first_frame_time()).unwrap(), pts0)
}

fn ticks_between(later: Timestamp, earlier: Timestamp) -> f64 {
    later.duration_since(earlier).as_secs_f64() * Pts90k::HZ as f64
}

#[test]
fn pmt_lists_video_and_audio_pids() {
    let events = parse(&fixture());
    let pmt = events
        .iter()
        .find_map(|e| match e {
            TsEvent::Pmt(p) => Some(p),
            _ => None,
        })
        .expect("a PMT");
    assert_eq!(pmt.video_pid(), Some(Pid::new(0x100)));
    assert_eq!(pmt.audio_pids(), vec![Pid::new(0x101)]);
    assert_eq!(pmt.caption_pids(), vec![]);
}

#[test]
fn video_pes_count_matches_ffprobe_frame_count() {
    let expected: usize = ffprobe_value(&[
        "-select_streams",
        "v",
        "-count_packets",
        "-show_entries",
        "stream=nb_read_packets",
        "-of",
        "csv=p=0",
    ]);
    assert_eq!(video_pes(&parse(&fixture())).len(), expected);
}

#[test]
fn first_video_pts_matches_ffprobe_start_time() {
    let start: f64 = ffprobe_value(&[
        "-select_streams",
        "v",
        "-show_entries",
        "stream=start_time",
        "-of",
        "csv=p=0",
    ]);
    let first = video_pes(&parse(&fixture()))[0].pts.unwrap();
    assert!(
        (first.ticks() as f64 - start * 90_000.0).abs() <= 1.0,
        "first PTS {} vs ffprobe {start}",
        first.ticks()
    );
}

/// Byte offsets of the video packets ffprobe flags as key frames.
fn ffprobe_keyframe_offsets() -> Vec<u64> {
    ffprobe(&[
        "-select_streams",
        "v",
        "-show_entries",
        "packet=pos,flags",
        "-of",
        "csv=p=0",
    ])
    .lines()
    .filter(|l| l.contains('K'))
    .map(|l| l.split(',').next().unwrap().parse().unwrap())
    .collect()
}

fn keyframe_offsets(ts: &[u8]) -> Vec<u64> {
    index(&parse(ts))
        .frames()
        .filter(|f| f.keyframe)
        .map(|f| f.offset)
        .collect()
}

#[test]
fn keyframes_match_ffprobe_with_and_without_random_access_flags() {
    let expected = ffprobe_keyframe_offsets();
    assert!(expected.len() > 1);
    let mut ts = fixture();
    assert_eq!(keyframe_offsets(&ts), expected);

    // Clear random_access_indicator everywhere, so only the MPEG-2 payload can tell.
    for p in ts.as_chunks_mut::<PACKET_LEN>().0 {
        if p[3] & 0x20 != 0 && p[4] > 0 {
            p[5] &= !0x40;
        }
    }
    assert_eq!(keyframe_offsets(&ts), expected);
}

#[test]
fn keyframe_lookup_points_at_the_gop_start() {
    let idx = index(&parse(&fixture()));
    let frames: Vec<_> = idx.frames().copied().collect();
    let target = frames[20];
    let key = idx.keyframe_at_or_before(target.pts).unwrap();
    assert!(key.keyframe && key.offset <= target.offset);
    assert!(
        frames
            .iter()
            .filter(|f| f.keyframe && f.offset > key.offset)
            .all(|f| f.offset > target.offset)
    );
}

#[test]
fn chunked_feeding_gives_identical_events() {
    let (ts, _) = with_tot(&fixture());
    let whole = parse(&ts);
    assert!(whole.iter().any(|e| matches!(e, TsEvent::Tot(_))));
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    for max in [1usize, 7, 188, 189, 1000, 65_536] {
        let mut parser = TsParser::new();
        let mut events = Vec::new();
        let mut rest = &ts[..];
        while !rest.is_empty() {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            let n = (1 + rng as usize % max).min(rest.len());
            parser.feed(&rest[..n], &mut events);
            rest = &rest[n..];
        }
        assert_eq!(events, whole, "chunks of 1..={max} bytes");
    }
}

#[test]
fn resyncs_after_junk_between_packets() {
    let ts = fixture();
    let cut = 5_000 * PACKET_LEN;
    let junk: Vec<u8> = (0..100u8)
        .map(|i| if i % 9 == 0 { 0x47 } else { i })
        .collect();
    let damaged = [&ts[..cut], &junk[..], &ts[cut..]].concat();
    let pts = |events: &[TsEvent]| video_pes(events).iter().map(|p| p.pts).collect::<Vec<_>>();
    assert_eq!(pts(&parse(&damaged)), pts(&parse(&ts)));
}

#[test]
fn tot_round_trips_the_injected_time() {
    let (ts, pts0) = with_tot(&fixture());
    let tots: Vec<_> = parse(&ts)
        .into_iter()
        .filter_map(|e| match e {
            TsEvent::Tot(t) => Some(t),
            _ => None,
        })
        .collect();
    let times: Vec<String> = tots.iter().map(|t| t.time.to_string()).collect();
    let expected: Vec<String> = (0..10).map(|s| format!("2026-12-05T12:00:0{s}Z")).collect();
    assert_eq!(times, expected);
    for t in &tots {
        // Where the TOT sits on the clock must agree with the time it carries.
        let at = first_frame_time()
            + SignedDuration::from_nanos(t.stc.unwrap().since(pts0) * 100_000 / 9);
        let err_ms = at.duration_since(t.time).as_secs_f64() * 1000.0;
        assert!(err_ms.abs() < 3.0, "TOT {} is {err_ms:.2} ms off", t.time);
    }
}

#[test]
fn broadcast_time_of_a_mid_stream_frame_is_exact_to_the_frame() {
    let (ts, pts0) = with_tot(&fixture());
    let idx = index(&parse(&ts));
    for n in [45i64, 150, 299] {
        let pts = pts0.add_ticks(n * FRAME_TICKS);
        assert!(
            idx.frames().any(|f| f.pts == pts),
            "frame {n} is in the stream"
        );
        let ticks = ticks_between(idx.broadcast_time(pts).unwrap(), first_frame_time());
        assert_eq!((ticks / FRAME_TICKS as f64).round() as i64, n);
        assert!(
            (ticks - (n * FRAME_TICKS) as f64).abs() < 270.0,
            "frame {n} off by {} ticks",
            ticks - (n * FRAME_TICKS) as f64
        );
    }
}

#[test]
fn psi_packets_let_a_parser_started_mid_stream_follow_the_program_at_once() {
    let ts = fixture();
    let mut whole = TsParser::new();
    let mut events = Vec::new();
    whole.feed(&ts, &mut events);
    let pat = events
        .iter()
        .find(|e| matches!(e, TsEvent::Pat(_)))
        .unwrap();
    let pmt = events
        .iter()
        .find(|e| matches!(e, TsEvent::Pmt(_)))
        .unwrap();
    let prefix = whole.psi_packets();
    assert_eq!(prefix.len() % PACKET_LEN, 0);

    // Fed the prefix and then the stream from a keyframe in the middle, a fresh parser sees the
    // same PAT and PMT first and reports that keyframe's PES.
    let key = video_pes(&events)
        .into_iter()
        .filter(|p| p.random_access)
        .nth(3)
        .unwrap();
    let mut mid = TsParser::new();
    let mut seen = Vec::new();
    mid.feed(&prefix, &mut seen);
    assert_eq!(seen, vec![pat.clone(), pmt.clone()]);
    mid.feed(&ts[key.offset as usize..], &mut seen);
    let first = video_pes(&seen)[0];
    assert_eq!((first.pts, first.random_access), (key.pts, true));
}
