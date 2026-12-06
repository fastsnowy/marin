//! Random access into fixtures/sample.ts (scripts/make-fixture.sh): a 10 s, 29.97 fps stream.

use std::path::PathBuf;

use marin_ts::seek::{
    FileTsSource, SeekTarget, SliceTsSource, TsProbe, TsSource, find_ts_sync, probe_ts,
    seek_keyframe,
};
use marin_ts::{PACKET_LEN, Pes, SYNC_BYTE, TsEvent, TsParser};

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

fn packets(n: usize) -> Vec<u8> {
    let mut p = vec![0xAA; n * PACKET_LEN];
    p.chunks_mut(PACKET_LEN).for_each(|c| c[0] = SYNC_BYTE);
    p
}

#[test]
fn find_ts_sync_on_aligned_and_unaligned_buffers() {
    let aligned = packets(4);
    assert_eq!(find_ts_sync(&aligned), Some(0));

    let mut unaligned = vec![0x00, 0x47, 0x12, 0x99, 0x47];
    unaligned.extend_from_slice(&packets(4));
    // The 0x47 bytes at 1 and 4 are not followed by another one a packet later.
    assert_eq!(find_ts_sync(&unaligned), Some(5));

    // A buffer ending mid-packet confirms with the strides it reaches.
    assert_eq!(find_ts_sync(&aligned[100..PACKET_LEN + 1]), Some(88));
    assert_eq!(find_ts_sync(&[0x00; 400]), None);
    assert_eq!(find_ts_sync(&[]), None);
}

#[test]
fn probe_reads_duration_and_opening_tables() {
    let ts = fixture();
    let source = FileTsSource::open(&fixture_path()).unwrap();
    assert_eq!(source.len(), ts.len() as u64);
    let probe = probe_ts(&source).unwrap();
    assert_eq!(probe.total_bytes, ts.len() as u64);
    // 300 pictures: 299 frame periods between the first and last PTS.
    assert!(
        (9_900..=10_050).contains(&probe.duration_ms),
        "duration {} ms",
        probe.duration_ms
    );
    assert_eq!(
        probe.end_pts.since(probe.start_pts) as u64 / 90,
        probe.duration_ms
    );
    assert!(!probe.initial_psi.is_empty());
    assert_eq!(probe.initial_psi.len() % PACKET_LEN, 0);

    let mut events = Vec::new();
    TsParser::new().feed(&probe.initial_psi, &mut events);
    assert!(matches!(
        events.as_slice(),
        [TsEvent::Pat(_), TsEvent::Pmt(_)]
    ));
}

#[test]
fn probe_of_a_stream_without_timestamps_fails() {
    assert!(probe_ts(&SliceTsSource(packets(100))).is_err());
    assert!(probe_ts(&SliceTsSource(Vec::new())).is_err());
}

/// The first video PES when `psi_packets` and the source from `byte_offset` are parsed as one
/// stream, as a player that opens the source there would.
fn first_frame(ts: &[u8], target: &SeekTarget) -> Pes {
    let start = target.byte_offset as usize;
    assert_eq!(ts[start], SYNC_BYTE);
    let stream = [&target.psi_packets[..], &ts[start..]].concat();
    let mut events = Vec::new();
    TsParser::new().feed(&stream, &mut events);
    let video = events
        .iter()
        .find_map(|e| match e {
            TsEvent::Pmt(pmt) => pmt.video_pid(),
            _ => None,
        })
        .expect("a PMT before the first frame");
    *events
        .iter()
        .find_map(|e| match e {
            TsEvent::Pes(p) if p.pid == video => Some(p),
            _ => None,
        })
        .expect("a video frame after the seek point")
}

fn check_seek(ts: &[u8], probe: &TsProbe, target_ms: u64) -> SeekTarget {
    let source = SliceTsSource(ts.to_vec());
    let target = seek_keyframe(&source, probe, target_ms).unwrap();
    assert!(
        target.actual_ms <= target_ms + 500,
        "{target_ms} ms opened at {} ms",
        target.actual_ms
    );
    assert!(!target.psi_packets.is_empty());
    let first = first_frame(ts, &target);
    // Mid-stream, the keyframe is the very first packet after the tables. At byte 0 the
    // stream's own tables come first.
    if target.byte_offset > 0 {
        assert_eq!(first.offset, target.psi_packets.len() as u64);
    }
    assert!(first.random_access, "{target_ms} ms opens on a keyframe");
    let pts = first.pts.unwrap();
    assert_eq!(pts.since(probe.start_pts) as u64 / 90, target.actual_ms);
    target
}

#[test]
fn seek_to_the_start_opens_at_byte_zero() {
    let ts = fixture();
    let probe = probe_ts(&SliceTsSource(ts.clone())).unwrap();
    let target = check_seek(&ts, &probe, 0);
    assert_eq!((target.byte_offset, target.actual_ms), (0, 0));
    assert_eq!(target.psi_packets, probe.initial_psi);
}

#[test]
fn seek_to_the_middle_opens_on_the_keyframe_before_it() {
    let ts = fixture();
    let probe = probe_ts(&SliceTsSource(ts.clone())).unwrap();
    let mid = probe.duration_ms / 2;
    let target = check_seek(&ts, &probe, mid);
    assert!(target.byte_offset > 0 && target.byte_offset < ts.len() as u64);
    // -g 15 at 29.97 fps: a keyframe every half second.
    assert!(target.actual_ms <= mid && mid - target.actual_ms < 520);
}

#[test]
fn seek_near_the_end_and_past_it() {
    let ts = fixture();
    let probe = probe_ts(&SliceTsSource(ts.clone())).unwrap();
    let near = check_seek(&ts, &probe, probe.duration_ms - 500);
    assert!(near.actual_ms + 520 > probe.duration_ms - 500);
    // Past the end clamps to the last keyframe.
    let past = check_seek(&ts, &probe, probe.duration_ms + 60_000);
    assert!(past.byte_offset >= near.byte_offset);
    assert!(past.actual_ms <= probe.duration_ms);
}

#[test]
fn seek_targets_advance_with_time() {
    let ts = fixture();
    let source = SliceTsSource(ts.clone());
    let probe = probe_ts(&source).unwrap();
    let targets: Vec<SeekTarget> = (1..10)
        .map(|s| seek_keyframe(&source, &probe, s * 1000).unwrap())
        .collect();
    for pair in targets.windows(2) {
        assert!(pair[0].byte_offset < pair[1].byte_offset);
        assert!(pair[0].actual_ms < pair[1].actual_ms);
    }
}
