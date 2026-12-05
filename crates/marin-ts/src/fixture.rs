//! Test-stream tooling. ffmpeg's muxer writes no TOT, no ARIB component tags and no captions, so
//! these add them: [`inject_tot`] a TOT per second, [`arib_pmt`] and [`replace_pmt`] a PMT with
//! component tags and a caption stream (optionally changing mid-stream), [`insert_pes`] the
//! caption PES.

use jiff::Timestamp;
use marin_core::Pts90k;

use crate::Pid;
use crate::packet::{PACKET_LEN, Packet};
use crate::parser::{TsEvent, TsParser};
use crate::psi::{self, SectionAssembler, StreamKind, crc32, encode_jst};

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
/// Each TOT goes in front of the first packet whose system clock reaches that second (see
/// [`packet_clocks`]). `ts` must be whole packets. `None` when `ts` has fewer than two PCRs.
pub fn inject_tot(ts: &[u8], pts: Pts90k, at: Timestamp) -> Option<Vec<u8>> {
    let (packets, _) = ts.as_chunks::<PACKET_LEN>();
    let clocks = packet_clocks(packets)?;
    let at_ticks = at.as_nanosecond() * Pts90k::HZ as i128 / 1_000_000_000;
    let second = Pts90k::HZ as i128;
    let mut next: Option<i128> = None;
    let mut continuity = 0u8;
    let mut out = Vec::with_capacity(ts.len() + ts.len() / 100);
    for (packet, clock) in packets.iter().zip(clocks) {
        let wall = at_ticks + i128::from(clock.since(pts));
        let next =
            next.get_or_insert(wall.div_euclid(second) + i128::from(wall.rem_euclid(second) != 0));
        while wall >= *next * second {
            out.extend_from_slice(&tot_packet(
                Timestamp::from_second(*next as i64).ok()?,
                continuity,
            )?);
            continuity = continuity.wrapping_add(1);
            *next += 1;
        }
        out.extend_from_slice(packet);
    }
    Some(out)
}

/// The system clock at each packet: linear between the PCRs either side of it (ISO 13818-1
/// 2.4.2.2), extended from the nearest pair before the first PCR and after the last. `None` with
/// fewer than two PCRs.
fn packet_clocks(packets: &[[u8; PACKET_LEN]]) -> Option<Vec<Pts90k>> {
    let pcrs: Vec<(usize, Pts90k)> = packets
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((i, Packet::parse(p)?.pcr?)))
        .collect();
    if pcrs.len() < 2 {
        return None;
    }
    let mut segment = 0;
    let clocks = (0..packets.len())
        .map(|i| {
            while segment + 2 < pcrs.len() && pcrs[segment + 1].0 <= i {
                segment += 1;
            }
            let ((i0, c0), (i1, c1)) = (pcrs[segment], pcrs[segment + 1]);
            let delta = (i as i128 - i0 as i128) * i128::from(c1.since(c0)) / (i1 - i0) as i128;
            c0.add_ticks(delta as i64)
        })
        .collect();
    Some(clocks)
}

/// The PMT PID and PMT section (table_id through CRC) of the first program in `ts`.
pub fn first_pmt(ts: &[u8]) -> Option<(Pid, Vec<u8>)> {
    let mut events = Vec::new();
    TsParser::new().feed(ts, &mut events);
    let pid = events.iter().find_map(|e| match e {
        TsEvent::Pat(pat) => Some(pat.programs.first()?.pmt_pid),
        _ => None,
    })?;
    let mut assembler = SectionAssembler::default();
    let mut sections = Vec::new();
    for p in ts
        .as_chunks::<PACKET_LEN>()
        .0
        .iter()
        .filter_map(Packet::parse)
    {
        if p.pid == pid {
            assembler.push(p.payload, p.payload_unit_start, &mut sections);
            if let Some(s) = sections.iter().find(|s| s.first() == Some(&0x02)) {
                return Some((pid, s.clone()));
            }
        }
    }
    None
}

/// Component tags ARIB gives the first video and the first audio stream; later ones count up.
const FIRST_VIDEO_TAG: u8 = 0x00;
const FIRST_AUDIO_TAG: u8 = 0x10;
/// Stream identifier descriptor with tag 0x30 (the first caption stream), then the data
/// component descriptor with data_component_id 0x0008 (ARIB captions) and its
/// additional_arib_caption_info. FFmpeg 6.1 and later need both to see ARIB captions.
const CAPTION_DESCRIPTORS: [u8; 8] = [0x52, 0x01, 0x30, 0xFD, 0x03, 0x00, 0x08, 0x3D];

/// Rewrites a PMT section the way an ARIB broadcast lays it out: every video and audio stream
/// without a stream identifier descriptor gets one, tagged in stream order (video from 0x00,
/// audio from 0x10), and a caption stream (private PES, stream type 0x06) on `caption` follows
/// them unless the PMT already has that PID. Streams on the `without` PIDs are left out; they
/// still use up their tag, so the tags match the PMT that lists them. The section carries
/// `version`. `None` if `section` is not an intact PMT.
pub fn arib_pmt(section: &[u8], caption: Pid, without: &[Pid], version: u8) -> Option<Vec<u8>> {
    if section.len() < 16 || section[0] != 0x02 || crc32(section) != 0 {
        return None;
    }
    let body = &section[8..section.len() - 4];
    let info_len = usize::from(u16::from_be_bytes([body[2], body[3]]) & 0x0FFF);
    let mut out = section[..8].to_vec();
    out[5] = 0xC1 | (version & 0x1F) << 1;
    out.extend_from_slice(body.get(..4 + info_len)?);
    let mut rest = &body[4 + info_len..];
    let (mut video, mut audio) = (FIRST_VIDEO_TAG, FIRST_AUDIO_TAG);
    let mut has_caption = false;
    while rest.len() >= 5 {
        let stream_type = rest[0];
        let pid = Pid::new(u16::from_be_bytes([rest[1], rest[2]]));
        let es_len = usize::from(u16::from_be_bytes([rest[3], rest[4]]) & 0x0FFF);
        let descriptors = rest.get(5..5 + es_len)?;
        rest = &rest[5 + es_len..];
        has_caption |= pid == caption;
        let tag = match StreamKind::classify(stream_type, None) {
            StreamKind::Video(_) => Some(next_tag(&mut video)),
            StreamKind::Audio => Some(next_tag(&mut audio)),
            _ => None,
        };
        if without.contains(&pid) {
            continue;
        }
        let mut descriptors = descriptors.to_vec();
        if let Some(tag) = tag
            && psi::find_descriptor(&descriptors, 0x52).is_none()
        {
            descriptors.splice(0..0, [0x52, 0x01, tag]);
        }
        push_es(&mut out, stream_type, pid, &descriptors);
    }
    if !has_caption {
        push_es(&mut out, 0x06, caption, &CAPTION_DESCRIPTORS);
    }
    let section_length = u16::try_from(out.len() + 4 - 3)
        .ok()
        .filter(|&l| l <= 1021)?;
    out[1] = 0xB0 | (section_length >> 8) as u8;
    out[2] = section_length as u8;
    let crc = crc32(&out);
    out.extend_from_slice(&crc.to_be_bytes());
    Some(out)
}

fn next_tag(counter: &mut u8) -> u8 {
    *counter += 1;
    *counter - 1
}

fn push_es(out: &mut Vec<u8>, stream_type: u8, pid: Pid, descriptors: &[u8]) {
    let [pid_hi, pid_lo] = pid.value().to_be_bytes();
    let len = descriptors.len() as u16;
    out.extend_from_slice(&[
        stream_type,
        0xE0 | pid_hi,
        pid_lo,
        0xF0 | (len >> 8) as u8,
        len as u8,
    ]);
    out.extend_from_slice(descriptors);
}

/// Returns `ts` with each PMT on `pid` replaced by the section in force at the system clock of
/// its first packet: the last of `versions` (start time, section) that has started, or the first
/// before any has. `versions` must be in start order. Continuity counters on `pid` are
/// renumbered from 0. `None` when `ts` has fewer than two PCRs.
pub fn replace_pmt(ts: &[u8], pid: Pid, versions: &[(Pts90k, Vec<u8>)]) -> Option<Vec<u8>> {
    let (packets, _) = ts.as_chunks::<PACKET_LEN>();
    let clocks = packet_clocks(packets)?;
    let mut continuity = 0u8;
    let mut out = Vec::with_capacity(ts.len());
    for (packet, clock) in packets.iter().zip(clocks) {
        let Some(p) = Packet::parse(packet).filter(|p| p.pid == pid) else {
            out.extend_from_slice(packet);
            continue;
        };
        if !p.payload_unit_start {
            continue;
        }
        let current = versions
            .iter()
            .rev()
            .find(|(from, _)| clock.since(*from) >= 0)
            .or(versions.first());
        if let Some((_, section)) = current {
            let start = out.len();
            psi::section_packets(pid, section, &mut out);
            for packet in out[start..].as_chunks_mut::<PACKET_LEN>().0 {
                packet[3] = packet[3] & 0xF0 | continuity;
                continuity = (continuity + 1) & 0x0F;
            }
        }
    }
    Some(out)
}

/// A PES packet on private_stream_1 with a PTS, the way ARIB carries captions (`payload` from
/// data_identifier on).
pub fn private_pes(pts: Pts90k, payload: &[u8]) -> Vec<u8> {
    let t = pts.ticks();
    let length = (3 + 5 + payload.len()) as u16;
    let mut pes = vec![0x00, 0x00, 0x01, 0xBD];
    pes.extend_from_slice(&length.to_be_bytes());
    // Marker bits, data_alignment_indicator; PTS only; 5 header bytes.
    pes.extend_from_slice(&[0x84, 0x80, 0x05]);
    pes.extend_from_slice(&[
        0x21 | ((t >> 29) & 0x0E) as u8,
        (t >> 22) as u8,
        0x01 | ((t >> 14) & 0xFE) as u8,
        (t >> 7) as u8,
        0x01 | ((t << 1) & 0xFE) as u8,
    ]);
    pes.extend_from_slice(payload);
    pes
}

/// Returns `ts` with each PES of `pes` (time, PES packet) carried on `pid` and placed in front of
/// the first packet whose system clock reaches its time. A PES timed after the last packet is
/// left out. `pid` must not already be in use; its continuity counters start at 0. `pes` must
/// be in time order. `None` when `ts` has fewer than two PCRs.
pub fn insert_pes(ts: &[u8], pid: Pid, pes: &[(Pts90k, Vec<u8>)]) -> Option<Vec<u8>> {
    let (packets, _) = ts.as_chunks::<PACKET_LEN>();
    let clocks = packet_clocks(packets)?;
    let mut pending = pes.iter().peekable();
    let mut continuity = 0u8;
    let mut out =
        Vec::with_capacity(ts.len() + pes.iter().map(|(_, p)| p.len() + 184).sum::<usize>());
    for (packet, clock) in packets.iter().zip(clocks) {
        while let Some((_, p)) = pending.next_if(|(at, _)| clock.since(*at) >= 0) {
            pes_packets(pid, p, &mut continuity, &mut out);
        }
        out.extend_from_slice(packet);
    }
    Some(out)
}

/// Appends `pes` as TS packets on `pid`. The last packet is filled out with adaptation field
/// stuffing, since PES (unlike sections) may not be padded inside the payload.
fn pes_packets(pid: Pid, pes: &[u8], continuity: &mut u8, out: &mut Vec<u8>) {
    let [hi, lo] = pid.value().to_be_bytes();
    for (i, chunk) in pes.chunks(PACKET_LEN - 4).enumerate() {
        let mut packet = [0xFF; PACKET_LEN];
        let start = if i == 0 { 0x40 } else { 0 };
        let stuffing = PACKET_LEN - 4 - chunk.len();
        let control = if stuffing > 0 { 0x30 } else { 0x10 };
        packet[..4].copy_from_slice(&[0x47, hi | start, lo, control | *continuity]);
        if stuffing > 0 {
            // adaptation_field_length counts the bytes after itself; a non-empty field starts with
            // a flags byte of 0.
            packet[4] = (stuffing - 1) as u8;
            if stuffing > 1 {
                packet[5] = 0x00;
            }
        }
        packet[4 + stuffing..].copy_from_slice(chunk);
        out.extend_from_slice(&packet);
        *continuity = (*continuity + 1) & 0x0F;
    }
}
