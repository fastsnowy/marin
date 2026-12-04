//! Test-stream tooling. ffmpeg's muxer writes no TOT, so [`inject_tot`] adds one per second.

use jiff::Timestamp;
use marin_core::Pts90k;

use crate::packet::{PACKET_LEN, Packet};
use crate::psi::{crc32, encode_jst};

/// A TS packet on PID 0x14 carrying one TOT section with no descriptors.
/// `None` when `time` is outside the 16-bit MJD range.
pub fn tot_packet(time: Timestamp, continuity_counter: u8) -> Option<[u8; PACKET_LEN]> {
    let mut p = [0xFF; PACKET_LEN];
    // Sync, payload_unit_start + PID 0x0014, payload only, then pointer_field 0.
    p[..5].copy_from_slice(&[0x47, 0x40, 0x14, 0x10 | (continuity_counter & 0x0F), 0x00]);
    let section = &mut p[5..19];
    // table_id 0x73, section_length 11, JST_time, descriptors_loop_length 0, CRC.
    section[..3].copy_from_slice(&[0x73, 0x70, 0x0B]);
    section[3..8].copy_from_slice(&encode_jst(time)?);
    section[8..10].copy_from_slice(&[0xF0, 0x00]);
    let crc = crc32(&section[..10]);
    section[10..].copy_from_slice(&crc.to_be_bytes());
    Some(p)
}

/// Returns `ts` with a TOT inserted at each whole second of broadcast time, given that the
/// picture with PTS `pts` is presented at `at`.
///
/// Each TOT goes in front of the first packet whose system clock reaches that second. The clock
/// at a packet is linear between the PCRs either side of it (ISO 13818-1 2.4.2.2), extended
/// from the nearest pair before the first PCR and after the last. `ts` must be whole packets.
/// `None` when `ts` has fewer than two PCRs.
pub fn inject_tot(ts: &[u8], pts: Pts90k, at: Timestamp) -> Option<Vec<u8>> {
    let packets: Vec<&[u8; PACKET_LEN]> = ts.chunks_exact(PACKET_LEN).map(|c| c.try_into().unwrap()).collect();
    // (packet index, PCR in ticks after `pts`)
    let pcrs: Vec<(usize, i64)> = packets
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((i, Packet::parse(p)?.pcr?.since(pts))))
        .collect();
    if pcrs.len() < 2 {
        return None;
    }
    let at_ticks = at.as_nanosecond() * Pts90k::HZ as i128 / 1_000_000_000;
    let second = Pts90k::HZ as i128;
    let mut segment = 0;
    let mut next: Option<i128> = None;
    let mut continuity = 0u8;
    let mut out = Vec::with_capacity(ts.len() + ts.len() / 100);
    for (i, packet) in packets.iter().enumerate() {
        while segment + 2 < pcrs.len() && pcrs[segment + 1].0 <= i {
            segment += 1;
        }
        let ((i0, c0), (i1, c1)) = (pcrs[segment], pcrs[segment + 1]);
        let stc = c0 as i128 + (i as i128 - i0 as i128) * (c1 - c0) as i128 / (i1 - i0) as i128;
        let wall = at_ticks + stc;
        let next = next.get_or_insert(wall.div_euclid(second) + i128::from(wall.rem_euclid(second) != 0));
        while wall >= *next * second {
            out.extend_from_slice(&tot_packet(Timestamp::from_second(*next as i64).ok()?, continuity)?);
            continuity = continuity.wrapping_add(1);
            *next += 1;
        }
        out.extend_from_slice(*packet);
    }
    Some(out)
}
