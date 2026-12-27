//! What a concurrent reader may see while the writer appends: the bytes it is told about are
//! already indexed, and every indexed frame can be opened.

use std::io::{ErrorKind, Read};
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use marin_buffer::{AtEnd, create};
use marin_core::Pts90k;
use marin_ts::{PACKET_LEN, Pid, fixture};

const VIDEO: Pid = Pid::new(0x100);

/// CRC-32/MPEG-2.
fn crc32(data: &[u8]) -> u32 {
    data.iter().fold(0xFFFF_FFFF, |crc, &b| {
        (0..8).fold(crc ^ u32::from(b) << 24, |c, _| {
            if c & 0x8000_0000 != 0 {
                c << 1 ^ 0x04C1_1DB7
            } else {
                c << 1
            }
        })
    })
}

fn section_packet(pid: Pid, mut section: Vec<u8>) -> [u8; PACKET_LEN] {
    section.extend(crc32(&section).to_be_bytes());
    let [hi, lo] = pid.value().to_be_bytes();
    let mut packet = [0xFF; PACKET_LEN];
    packet[..5].copy_from_slice(&[0x47, 0x40 | hi, lo, 0x10, 0]);
    packet[5..5 + section.len()].copy_from_slice(&section);
    packet
}

/// PAT and PMT of a programme with one MPEG-2 video stream on [`VIDEO`].
fn psi() -> Vec<u8> {
    let pat = vec![0x00, 0xB0, 0x0D, 0, 1, 0xC1, 0, 0, 0, 1, 0xF0, 0x00];
    let pmt = vec![
        0x02, 0xB0, 0x12, 0, 1, 0xC1, 0, 0, 0xE1, 0x00, 0xF0, 0, 0x02, 0xE1, 0x00, 0xF0, 0,
    ];
    [
        section_packet(Pid::PAT, pat),
        section_packet(Pid::new(0x1000), pmt),
    ]
    .concat()
}

/// A random access picture that fits in one packet.
fn picture(n: u64) -> [u8; PACKET_LEN] {
    let mut pes = fixture::private_pes(Pts90k::new(n * 3003), &[0, 0, 1, 0xB3]);
    pes[3] = 0xE0;
    pes.resize(PACKET_LEN - 4, 0);
    let [hi, lo] = VIDEO.value().to_be_bytes();
    let mut packet = [0; PACKET_LEN];
    packet[..4].copy_from_slice(&[0x47, 0x40 | hi, lo, 0x10 | (n & 0x0F) as u8]);
    packet[4..].copy_from_slice(&pes);
    packet
}

#[test]
fn readers_never_see_the_end_or_the_oldest_byte_ahead_of_the_index() {
    let path = std::env::temp_dir().join(format!("marin-buffer-order-{}", std::process::id()));
    let (mut writer, buffer) = create(&path, NonZeroU64::new(64).unwrap()).unwrap();
    writer.append(&psi()).unwrap();
    writer.append(&picture(0)).unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        let reader = s.spawn(|| {
            let mut checks = 0u32;
            while !done.load(SeqCst) {
                let end = buffer.retained().end;
                let (oldest, first, last) = buffer.with_index(|i| {
                    let mut frames = i.frames();
                    let first = frames.next().unwrap().offset;
                    let last = frames.next_back().map_or(first, |f| f.offset);
                    (buffer.retained().start, first, last)
                });
                // Every packet after the tables is a picture.
                assert!(
                    last + PACKET_LEN as u64 >= end,
                    "end {end}, indexed to {last}"
                );
                assert!(first >= oldest, "oldest {oldest}, index starts at {first}");
                assert!(buffer.stream(last, AtEnd::Stop).is_ok() || buffer.retained().start > last);
                checks += 1;
            }
            checks
        });
        for n in 1..60_000 {
            writer.append(&picture(n)).unwrap();
        }
        done.store(true, SeqCst);
        assert!(reader.join().unwrap() > 0);
    });
}

#[test]
fn a_follower_finds_every_byte_it_reads_in_the_index() {
    let path = std::env::temp_dir().join(format!("marin-buffer-wake-{}", std::process::id()));
    let (mut writer, buffer) = create(&path, NonZeroU64::new(4096).unwrap()).unwrap();
    writer.append(&psi()).unwrap();
    let start = buffer.retained().end;
    let mut stream = buffer.stream(start, AtEnd::Follow).unwrap();
    let position = stream.position();
    std::thread::scope(|s| {
        s.spawn(move || {
            for n in 0..4_000 {
                writer.append(&picture(n)).unwrap();
            }
        });
        let mut chunk = [0; PACKET_LEN];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => panic!("{e}"),
            }
            let read_to = position.load(SeqCst);
            if read_to > start {
                let last = buffer.with_index(|i| i.frames().next_back().map(|f| f.offset));
                assert!(last.is_some_and(|l| l + PACKET_LEN as u64 >= read_to));
            }
        }
    });
}
