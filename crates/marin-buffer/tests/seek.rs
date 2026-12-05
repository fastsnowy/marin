//! A buffer filled from a seek point in fixtures/sample.ts (scripts/make-fixture.sh), as a player
//! that opens a recording mid-file fills it.

use std::io::Read;
use std::num::NonZeroU64;
use std::path::PathBuf;

use marin_buffer::{AtEnd, RingBuffer, Writer, create, create_with_psi};
use marin_ts::seek::{SeekTarget, SliceTsSource, TsProbe, probe_ts, seek_keyframe};
use marin_ts::{IndexEntry, PACKET_LEN, Pid, TsEvent, TsParser};

fn fixture() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
    std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "{}: {e}. Run scripts/make-fixture.sh first.",
            path.display()
        )
    })
}

fn path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("marin-buffer-seek-{}-{name}", std::process::id()))
}

fn packets(n: u64) -> NonZeroU64 {
    NonZeroU64::new(n).unwrap()
}

fn seek_mid(ts: &[u8]) -> (TsProbe, SeekTarget) {
    let source = SliceTsSource(ts.to_vec());
    let probe = probe_ts(&source).unwrap();
    let target = seek_keyframe(&source, &probe, probe.duration_ms / 2).unwrap();
    assert!(target.byte_offset > 0);
    (probe, target)
}

fn pump(w: &mut Writer, bytes: &[u8]) {
    bytes.chunks(65_536).for_each(|c| w.append(c).unwrap());
}

fn frames(buf: &RingBuffer) -> Vec<IndexEntry> {
    buf.with_index(|i| i.frames().copied().collect())
}

fn read_all(buf: &RingBuffer, at: u64) -> Vec<u8> {
    let mut out = Vec::new();
    buf.stream(at, AtEnd::Stop)
        .unwrap()
        .read_to_end(&mut out)
        .unwrap();
    out
}

#[test]
fn seeded_buffer_indexes_the_seek_keyframe_and_streams_tables_first() {
    let ts = fixture();
    let (probe, target) = seek_mid(&ts);
    let psi = &target.psi_packets;
    let tail = &ts[target.byte_offset as usize..];
    let (mut w, buf) = create_with_psi(&path("seeded"), packets(100_000), psi).unwrap();
    pump(&mut w, tail);

    // The keyframe at the seek point is the first frame indexed, right after the tables.
    let frames = frames(&buf);
    let first = frames[0];
    assert_eq!(first.offset, psi.len() as u64);
    assert!(first.keyframe);
    assert_eq!(first.elapsed, 0);
    assert_eq!(
        first.pts.since(probe.start_pts) as u64 / 90,
        target.actual_ms
    );
    // Every frame after the seek point is indexed, at its source offset moved by the tables.
    let mut events = Vec::new();
    TsParser::new().feed(&ts, &mut events);
    let source_frames: Vec<u64> = events
        .iter()
        .filter_map(|e| match e {
            TsEvent::Pes(p) if p.pid == Pid::new(0x100) && p.offset >= target.byte_offset => {
                Some(p.offset)
            }
            _ => None,
        })
        .collect();
    let shift = |o: u64| o - target.byte_offset + psi.len() as u64;
    assert_eq!(
        frames.iter().map(|f| f.offset).collect::<Vec<_>>(),
        source_frames.iter().map(|&o| shift(o)).collect::<Vec<_>>()
    );

    // A stream from 0 reads the tables, then the source from the keyframe, and parses as such.
    let stream = read_all(&buf, 0);
    assert_eq!(stream, [&psi[..], tail].concat());
    let mut events = Vec::new();
    TsParser::new().feed(&stream, &mut events);
    assert!(matches!(events[..2], [TsEvent::Pat(_), TsEvent::Pmt(_)]));
    let TsEvent::Pes(pes) = events[2] else {
        panic!("the keyframe follows the tables, got {:?}", events[2]);
    };
    assert_eq!((pes.offset, pes.random_access), (psi.len() as u64, true));

    // A stream from a later keyframe opens with the same tables.
    let later = frames.iter().skip(1).find(|f| f.keyframe).unwrap();
    let from_later = read_all(&buf, later.offset);
    assert_eq!(&from_later[..psi.len()], &psi[..]);
    assert_eq!(&from_later[psi.len()..], &stream[later.offset as usize..]);
}

#[test]
fn without_seeding_the_seek_keyframe_is_lost() {
    let ts = fixture();
    let (_, target) = seek_mid(&ts);
    let (mut w, buf) = create(&path("unseeded"), packets(100_000)).unwrap();
    pump(&mut w, &ts[target.byte_offset as usize..]);
    // The parser waits for the next PAT and PMT, so the keyframe at offset 0 goes unindexed.
    assert!(frames(&buf).first().is_none_or(|f| f.offset > 0));
}

#[test]
fn plain_append_of_the_tables_indexes_the_same() {
    let ts = fixture();
    let (_, target) = seek_mid(&ts);
    let tail = &ts[target.byte_offset as usize..];
    let (mut seeded, a) =
        create_with_psi(&path("a"), packets(100_000), &target.psi_packets).unwrap();
    let (mut appended, b) = create(&path("b"), packets(100_000)).unwrap();
    appended.append(&target.psi_packets).unwrap();
    pump(&mut seeded, tail);
    pump(&mut appended, tail);
    assert_eq!(frames(&a), frames(&b));
}

#[test]
fn a_wrapped_seeded_buffer_still_streams_tables_first() {
    let ts = fixture();
    let (_, target) = seek_mid(&ts);
    let psi = &target.psi_packets;
    let tail = &ts[target.byte_offset as usize..];
    let capacity = (tail.len() / PACKET_LEN / 3) as u64;
    let (mut w, buf) = create_with_psi(&path("wrapped"), packets(capacity), psi).unwrap();
    pump(&mut w, tail);
    assert!(
        buf.retained().start > 0,
        "the seeded tables were overwritten"
    );
    let key = buf.with_index(|i| i.frames().find(|f| f.keyframe).copied().unwrap());
    let stream = read_all(&buf, key.offset);
    assert_eq!(&stream[..psi.len()], &psi[..]);
    let mut events = Vec::new();
    TsParser::new().feed(&stream, &mut events);
    let first = events.iter().find_map(|e| match e {
        TsEvent::Pes(p) if p.pid == Pid::new(0x100) => Some(*p),
        _ => None,
    });
    assert_eq!(
        first.map(|p| (p.offset, p.random_access)),
        Some((psi.len() as u64, true))
    );
}

#[test]
fn seed_psi_rejects_partial_packets_and_a_started_buffer() {
    let ts = fixture();
    let (_, target) = seek_mid(&ts);
    let psi = &target.psi_packets;

    let (mut w, _) = create(&path("partial"), packets(100)).unwrap();
    assert!(w.seed_psi(&psi[..psi.len() - 1]).is_err());
    let mut unsynced = psi.clone();
    unsynced[0] = 0;
    assert!(w.seed_psi(&unsynced).is_err());
    w.seed_psi(&[]).unwrap();
    w.seed_psi(psi).unwrap();
    assert!(w.seed_psi(psi).is_err(), "a second seed lands mid-buffer");
}
