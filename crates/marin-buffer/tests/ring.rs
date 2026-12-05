use std::io::Read;
use std::num::NonZeroU64;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use marin_buffer::{AtEnd, ReadError, Reader, RingBuffer, Writer, create};
use marin_ts::{PACKET_LEN, Pid, TsEvent, TsParser};

const P: u64 = PACKET_LEN as u64;

fn buffer(name: &str, packets: u64) -> (Writer, RingBuffer) {
    let path = std::env::temp_dir().join(format!("marin-buffer-{}-{name}", std::process::id()));
    create(&path, NonZeroU64::new(packets).unwrap()).unwrap()
}

/// The byte written at logical offset `o`. 251 is prime and no test capacity is a multiple of
/// it, so a byte left over from the previous lap never matches.
fn pattern(range: Range<u64>) -> Vec<u8> {
    range.map(|o| (o % 251) as u8).collect()
}

fn read_to_end(r: &mut Reader) -> Result<Vec<u8>, ReadError> {
    let mut out = Vec::new();
    let mut buf = vec![0; 1000];
    loop {
        match r.read(&mut buf)? {
            0 => return Ok(out),
            n => out.extend_from_slice(&buf[..n]),
        }
    }
}

#[test]
fn wraps_and_keeps_the_last_capacity_bytes() {
    let (mut w, buf) = buffer("wrap", 4);
    let data = pattern(0..10 * P);
    // 100-byte chunks, so some writes straddle the end of the file.
    data.chunks(100).for_each(|c| w.append(c).unwrap());
    assert_eq!(buf.retained(), 6 * P..10 * P);
    assert_eq!(
        read_to_end(&mut buf.reader(6 * P).unwrap()).unwrap(),
        pattern(6 * P..10 * P)
    );
    assert_eq!(
        read_to_end(&mut buf.reader(7 * P + 5).unwrap()).unwrap(),
        pattern(7 * P + 5..10 * P)
    );
}

#[test]
fn a_chunk_larger_than_the_buffer_keeps_its_tail() {
    let (mut w, buf) = buffer("big", 3);
    w.append(&pattern(0..10 * P + 7)).unwrap();
    assert_eq!(buf.retained(), 7 * P + 7..10 * P + 7);
    assert_eq!(
        read_to_end(&mut buf.reader(7 * P + 7).unwrap()).unwrap(),
        pattern(7 * P + 7..10 * P + 7)
    );
}

#[test]
fn reading_overwritten_data_is_an_error() {
    let (mut w, buf) = buffer("overwritten", 4);
    w.append(&pattern(0..2 * P)).unwrap();
    let mut early = buf.reader(0).unwrap();
    w.append(&pattern(2 * P..9 * P)).unwrap();

    assert!(
        matches!(buf.reader(0), Err(ReadError::Overwritten { position: 0, oldest }) if oldest == 5 * P)
    );
    assert!(matches!(
        early.read(&mut [0; 10]),
        Err(ReadError::Overwritten { position: 0, .. })
    ));
    assert_eq!(early.position(), 0);
    assert!(matches!(
        buf.reader(9 * P + 1),
        Err(ReadError::NotWritten { .. })
    ));

    early.seek(buf.retained().start).unwrap();
    assert_eq!(read_to_end(&mut early).unwrap(), pattern(5 * P..9 * P));
}

#[test]
fn concurrent_readers_never_see_overwritten_bytes() {
    let (mut w, buf) = buffer("concurrent", 7);
    let total = 8_000_000u64;
    std::thread::scope(|s| {
        let readers: Vec<_> = (0..4)
            .map(|i| {
                let buf = buf.clone();
                let mut r = buf.reader(0).unwrap();
                s.spawn(move || {
                    let mut chunk = vec![0; 300 + i * 211];
                    let (mut verified, mut lapped) = (0u64, 0u64);
                    while r.position() < total {
                        match r.read(&mut chunk) {
                            Ok(0) => std::thread::yield_now(),
                            Ok(n) => {
                                let start = r.position() - n as u64;
                                assert_eq!(
                                    chunk[..n],
                                    pattern(start..r.position())[..],
                                    "bytes at {start}"
                                );
                                verified += n as u64;
                            }
                            Err(ReadError::Overwritten { .. }) => {
                                lapped += 1;
                                let _ = r.seek(buf.retained().start);
                            }
                            Err(e) => panic!("{e}"),
                        }
                    }
                    (verified, lapped)
                })
            })
            .collect();

        let mut offset = 0u64;
        let mut rng = 0x2545_F491_4F6C_DD1Du64;
        while offset < total {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            let n = (1 + rng % 2000).min(total - offset);
            w.append(&pattern(offset..offset + n)).unwrap();
            offset += n;
        }
        for r in readers {
            let (verified, lapped) = r.join().unwrap();
            eprintln!("reader verified {verified} bytes, lapped {lapped} times");
            assert!(verified > 0);
        }
    });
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

#[test]
fn index_follows_the_buffer_and_a_keyframe_can_be_replayed() {
    let raw = fixture();
    let first_pts = {
        let mut events = Vec::new();
        TsParser::new().feed(&raw, &mut events);
        events.iter().find_map(|e| match e {
            TsEvent::Pes(p) if p.pid == Pid::new(0x100) => p.pts,
            _ => None,
        })
    };
    let ts = marin_ts::fixture::inject_tot(
        &raw,
        first_pts.unwrap(),
        "2026-12-05T21:00:00+09:00".parse().unwrap(),
    )
    .unwrap();
    let packets = ts.len() as u64 / P;
    let (mut w, buf) = buffer("fixture", packets * 2 / 5);
    ts.chunks(65_536).for_each(|c| w.append(c).unwrap());

    let retained = buf.retained();
    assert_eq!(retained.end, ts.len() as u64);
    assert!(retained.start > 0, "the fixture must not fit");
    let (frames, oldest_frame, key, dated) = buf.with_index(|idx| {
        let last = *idx.frames().last().unwrap();
        (
            idx.frames().len(),
            idx.frames().next().unwrap().offset,
            idx.keyframe_at_or_before(last.pts).unwrap(),
            idx.broadcast_time(last.pts),
        )
    });
    assert!(frames > 30 && oldest_frame >= retained.start);
    assert!(
        dated.is_some(),
        "a TOT anchor still dates the retained frames"
    );

    // Seek back to the keyframe and parse from there.
    let bytes = read_to_end(&mut buf.reader(key.offset).unwrap()).unwrap();
    assert_eq!(bytes, ts[key.offset as usize..]);
    let mut events = Vec::new();
    let mut parser = TsParser::starting_at(key.offset);
    parser.feed(&bytes, &mut events);
    let first = events.iter().find_map(|e| match e {
        TsEvent::Pes(p) if p.pid == Pid::new(0x100) => Some(*p),
        _ => None,
    });
    // A reader that starts mid-stream must wait for PAT and PMT before it knows the video PID, so
    // check the first video PES it reports against the index rather than demand it be the keyframe.
    let first = first.expect("video PES after the keyframe");
    assert!(first.offset >= key.offset);
    assert!(buf.with_index(|idx| {
        idx.frames()
            .any(|f| f.offset == first.offset && Some(f.pts) == first.pts)
    }));
}

#[test]
fn a_following_stream_waits_for_the_writer_and_ends_when_it_drops() {
    let (mut w, buf) = buffer("follow", 64);
    let mut stream = buf.stream(0, AtEnd::Follow).unwrap();
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        // read_to_end retries Interrupted, as FFmpeg's custom I/O does.
        stream.read_to_end(&mut out).unwrap();
        out
    });
    let data = pattern(0..40 * P + 17);
    for chunk in data.chunks(1000) {
        w.append(chunk).unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(w);
    assert_eq!(reader.join().unwrap(), data);
}

#[test]
fn a_stopping_stream_ends_where_the_writer_is() {
    let (mut w, buf) = buffer("stop", 64);
    w.append(&pattern(0..10 * P)).unwrap();
    let mut out = Vec::new();
    buf.stream(3 * P, AtEnd::Stop)
        .unwrap()
        .read_to_end(&mut out)
        .unwrap();
    // No PAT or PMT has been written, so there is no prefix to add.
    assert_eq!(out, pattern(3 * P..10 * P));
}

#[test]
fn a_stream_opened_mid_stream_starts_with_the_latest_pat_and_pmt() {
    let ts = fixture();
    let (mut w, buf) = buffer("psi", ts.len() as u64 / P + 1);
    ts.chunks(10_000).for_each(|c| w.append(c).unwrap());
    let key = buf.with_index(|idx| *idx.frames().filter(|f| f.keyframe).nth(5).unwrap());

    let mut from_start = Vec::new();
    let mut s = buf.stream(0, AtEnd::Stop).unwrap();
    s.read_to_end(&mut from_start).unwrap();
    assert_eq!(from_start, ts);
    assert_eq!(s.position().load(SeqCst), ts.len() as u64);

    let mut mid = Vec::new();
    buf.stream(key.offset, AtEnd::Stop)
        .unwrap()
        .read_to_end(&mut mid)
        .unwrap();
    let tail = &ts[key.offset as usize..];
    let (prefix, rest) = mid.split_at(mid.len() - tail.len());
    assert_eq!(rest, tail);
    let mut events = Vec::new();
    TsParser::new().feed(prefix, &mut events);
    assert!(matches!(
        events.as_slice(),
        [TsEvent::Pat(_), TsEvent::Pmt(_)]
    ));
}

#[test]
fn a_lapped_following_stream_resumes_at_the_oldest_keyframe() {
    let ts = fixture();
    let packets = ts.len() as u64 / P;
    let (mut w, buf) = buffer("lapped", packets / 3);
    let mut stream = buf.stream(0, AtEnd::Follow).unwrap();
    ts.chunks(65_536).for_each(|c| w.append(c).unwrap());
    let oldest = buf.retained().start;
    assert!(oldest > 0);

    let mut chunk = vec![0; 4096];
    let err = stream.read(&mut chunk).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
    let resumed = stream.position().load(SeqCst);
    let first_key = buf.with_index(|idx| {
        idx.frames()
            .find(|f| f.keyframe && f.offset >= oldest)
            .unwrap()
            .offset
    });
    assert_eq!(resumed, first_key);
    let n = stream.read(&mut chunk).unwrap();
    assert_eq!(chunk[..n], ts[resumed as usize..resumed as usize + n]);
}
