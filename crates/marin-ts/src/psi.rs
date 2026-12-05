//! PSI/SI sections: reassembly across packets, and the PAT, PMT and ARIB TOT/TDT tables.

use jiff::Timestamp;

use crate::Pid;
use crate::packet::PACKET_LEN;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pat {
    pub transport_stream_id: u16,
    /// Programs in PAT order; program number 0 (the NIT pointer) is left out.
    pub programs: Vec<PatProgram>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PatProgram {
    /// The program number, which ARIB calls the service ID.
    pub number: u16,
    pub pmt_pid: Pid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pmt {
    pub program: u16,
    pub pcr_pid: Pid,
    pub streams: Vec<ElementaryStream>,
}

impl Pmt {
    /// The first video stream. ARIB lists the main video (component tag 0x00) first.
    pub fn video_pid(&self) -> Option<Pid> {
        self.streams
            .iter()
            .find(|s| matches!(s.kind, StreamKind::Video(_)))
            .map(|s| s.pid)
    }

    pub fn audio_pids(&self) -> Vec<Pid> {
        self.pids_of(StreamKind::Audio)
    }

    pub fn caption_pids(&self) -> Vec<Pid> {
        self.pids_of(StreamKind::Caption)
    }

    fn pids_of(&self, kind: StreamKind) -> Vec<Pid> {
        self.streams
            .iter()
            .filter(|s| s.kind == kind)
            .map(|s| s.pid)
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElementaryStream {
    pub pid: Pid,
    pub stream_type: u8,
    /// From the stream identifier descriptor (tag 0x52), which ARIB uses to tell streams apart.
    pub component_tag: Option<u8>,
    pub kind: StreamKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Video(VideoCodec),
    Audio,
    /// ARIB closed captions: private PES (stream type 0x06) with component tag 0x30..=0x37.
    Caption,
    /// ARIB superimposed text: private PES with component tag 0x38..=0x3F.
    Superimpose,
    Other,
}

impl StreamKind {
    pub(crate) fn classify(stream_type: u8, component_tag: Option<u8>) -> Self {
        match (stream_type, component_tag) {
            (0x01 | 0x02, _) => Self::Video(VideoCodec::Mpeg2),
            (0x1B, _) => Self::Video(VideoCodec::H264),
            (0x24, _) => Self::Video(VideoCodec::Hevc),
            (0x03 | 0x04 | 0x0F | 0x11, _) => Self::Audio,
            (0x06, Some(0x30..=0x37)) => Self::Caption,
            (0x06, Some(0x38..=0x3F)) => Self::Superimpose,
            _ => Self::Other,
        }
    }

    /// Streams carried as PES whose starts the parser reports.
    pub(crate) fn is_pes(self) -> bool {
        !matches!(self, Self::Other)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    Mpeg2,
    H264,
    Hevc,
}

/// ARIB TOT or TDT: the broadcaster's clock, to the second, at the moment the packet arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tot {
    /// Byte offset of the packet that carried the section.
    pub offset: u64,
    pub time: Timestamp,
    /// The system clock (PCR timeline, same clock as PTS) at `offset`, interpolated between the
    /// PCRs either side of it. `None` when the stream had no PCR yet.
    pub stc: Option<marin_core::Pts90k>,
}

const MJD_OF_UNIX_EPOCH: i64 = 40_587;
const JST_OFFSET_SECS: i64 = 9 * 3600;

/// Decodes ARIB `JST_time`: a 16-bit Modified Julian Date and BCD hh:mm:ss, in JST.
pub fn decode_jst(b: [u8; 5]) -> Option<Timestamp> {
    let mjd = i64::from(u16::from_be_bytes([b[0], b[1]]));
    let (h, m, s) = (bcd(b[2])?, bcd(b[3])?, bcd(b[4])?);
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    let secs = (mjd - MJD_OF_UNIX_EPOCH) * 86_400 + h * 3600 + m * 60 + s - JST_OFFSET_SECS;
    Timestamp::from_second(secs).ok()
}

/// Encodes `JST_time`, dropping fractional seconds. `None` outside the 16-bit MJD range
/// (1858-11-17 to 2038-04-22).
pub fn encode_jst(time: Timestamp) -> Option<[u8; 5]> {
    let local = time.as_second() + JST_OFFSET_SECS;
    let mjd = u16::try_from(local.div_euclid(86_400) + MJD_OF_UNIX_EPOCH).ok()?;
    let sod = local.rem_euclid(86_400);
    let to_bcd = |v: i64| ((v / 10) << 4 | (v % 10)) as u8;
    let [hi, lo] = mjd.to_be_bytes();
    Some([
        hi,
        lo,
        to_bcd(sod / 3600),
        to_bcd(sod / 60 % 60),
        to_bcd(sod % 60),
    ])
}

fn bcd(v: u8) -> Option<i64> {
    let (hi, lo) = (v >> 4, v & 0x0F);
    (hi < 10 && lo < 10).then_some(i64::from(hi * 10 + lo))
}

pub(crate) fn parse_pat(s: &[u8]) -> Option<Pat> {
    let body = long_section_body(s, 0x00)?;
    let programs = body
        .as_chunks::<4>()
        .0
        .iter()
        .map(|e| PatProgram {
            number: u16::from_be_bytes([e[0], e[1]]),
            pmt_pid: Pid::new(u16::from_be_bytes([e[2], e[3]])),
        })
        .filter(|p| p.number != 0)
        .collect();
    Some(Pat {
        transport_stream_id: u16::from_be_bytes([s[3], s[4]]),
        programs,
    })
}

pub(crate) fn parse_pmt(s: &[u8]) -> Option<Pmt> {
    let body = long_section_body(s, 0x02)?;
    if body.len() < 4 {
        return None;
    }
    let pcr_pid = Pid::new(u16::from_be_bytes([body[0], body[1]]));
    let info_len = usize::from(u16::from_be_bytes([body[2], body[3]]) & 0x0FFF);
    let mut rest = body.get(4 + info_len..)?;
    let mut streams = Vec::new();
    while rest.len() >= 5 {
        let stream_type = rest[0];
        let es_len = usize::from(u16::from_be_bytes([rest[3], rest[4]]) & 0x0FFF);
        let descriptors = rest.get(5..5 + es_len)?;
        let component_tag = find_descriptor(descriptors, 0x52).and_then(|d| d.first().copied());
        streams.push(ElementaryStream {
            pid: Pid::new(u16::from_be_bytes([rest[1], rest[2]])),
            stream_type,
            component_tag,
            kind: StreamKind::classify(stream_type, component_tag),
        });
        rest = &rest[5 + es_len..];
    }
    Some(Pmt {
        program: u16::from_be_bytes([s[3], s[4]]),
        pcr_pid,
        streams,
    })
}

/// The `JST_time` of a TDT (0x70) or TOT (0x73) section.
pub(crate) fn parse_tot_time(s: &[u8]) -> Option<Timestamp> {
    let valid = match s.first()? {
        0x70 => s.len() >= 8,
        0x73 => s.len() >= 14 && crc32(s) == 0,
        _ => false,
    };
    if !valid {
        return None;
    }
    decode_jst(s[3..8].try_into().ok()?)
}

/// The bytes between the 8-byte long-form header and the CRC, if the section is current and intact.
fn long_section_body(s: &[u8], table_id: u8) -> Option<&[u8]> {
    let ok =
        s.len() >= 12 && s[0] == table_id && s[1] & 0x80 != 0 && s[5] & 0x01 != 0 && crc32(s) == 0;
    ok.then(|| &s[8..s.len() - 4])
}

pub(crate) fn find_descriptor(mut d: &[u8], tag: u8) -> Option<&[u8]> {
    while d.len() >= 2 {
        let len = usize::from(d[1]);
        let body = d.get(2..2 + len)?;
        if d[0] == tag {
            return Some(body);
        }
        d = &d[2 + len..];
    }
    None
}

/// CRC-32/MPEG-2. Over a whole section including its CRC field, an intact section gives 0.
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Appends `section` as TS packets on `pid`: the first with payload_unit_start and pointer_field 0,
/// the rest continuing it, the last padded with 0xFF. Continuity counters start at 0.
pub(crate) fn section_packets(pid: Pid, section: &[u8], out: &mut Vec<u8>) {
    let [hi, lo] = pid.value().to_be_bytes();
    let mut rest = section;
    // A section is at most 4096 bytes, so the 4-bit counter never wraps here.
    for counter in 0u8.. {
        let first = counter == 0;
        let mut packet = [0xFF; PACKET_LEN];
        packet[..4].copy_from_slice(&[0x47, hi | if first { 0x40 } else { 0 }, lo, 0x10 | counter]);
        let payload = if first {
            packet[4] = 0;
            &mut packet[5..]
        } else {
            &mut packet[4..]
        };
        let n = payload.len().min(rest.len());
        payload[..n].copy_from_slice(&rest[..n]);
        rest = &rest[n..];
        out.extend_from_slice(&packet);
        if rest.is_empty() {
            return;
        }
    }
}

/// Longest section is 3 header bytes plus a 12-bit section_length.
const MAX_SECTION: usize = 3 + 0x0FFF;

/// Reassembles sections of one PID from packet payloads.
#[derive(Default)]
pub(crate) struct SectionAssembler {
    buf: Vec<u8>,
    active: bool,
}

impl SectionAssembler {
    /// Feeds one packet's payload and appends each section it completes (table_id through CRC).
    pub(crate) fn push(&mut self, payload: &[u8], unit_start: bool, out: &mut Vec<Vec<u8>>) {
        if unit_start {
            let Some((&pointer, rest)) = payload.split_first() else {
                return self.reset();
            };
            let Some((tail, head)) = rest.split_at_checked(usize::from(pointer)) else {
                return self.reset();
            };
            if self.active {
                self.buf.extend_from_slice(tail);
                self.drain(out);
            }
            self.buf.clear();
            self.buf.extend_from_slice(head);
            self.active = true;
        } else if self.active {
            self.buf.extend_from_slice(payload);
        } else {
            return;
        }
        self.drain(out);
        if self.buf.len() > MAX_SECTION {
            self.reset();
        }
    }

    pub(crate) fn reset(&mut self) {
        self.buf.clear();
        self.active = false;
    }

    fn drain(&mut self, out: &mut Vec<Vec<u8>>) {
        let mut start = 0;
        while self.buf.len() - start >= 3 && self.buf[start] != 0xFF {
            let len = 3
                + (usize::from(self.buf[start + 1] & 0x0F) << 8 | usize::from(self.buf[start + 2]));
            if self.buf.len() - start < len {
                break;
            }
            out.push(self.buf[start..start + len].to_vec());
            start += len;
        }
        if self.buf.get(start) == Some(&0xFF) {
            self.reset();
        } else {
            self.buf.drain(..start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_arib_example_time() {
        // ARIB STD-B10 / ETSI EN 300 468 Annex C: 93/10/13 12:45:00 is coded 0xC079124500.
        let t = decode_jst([0xC0, 0x79, 0x12, 0x45, 0x00]).unwrap();
        assert_eq!(t.to_string(), "1993-10-13T03:45:00Z");
    }

    #[test]
    fn jst_round_trips_and_rejects_bad_bcd() {
        let t: Timestamp = "2026-12-05T12:00:07Z".parse().unwrap();
        assert_eq!(decode_jst(encode_jst(t).unwrap()), Some(t));
        assert_eq!(decode_jst([0xC0, 0x79, 0x1A, 0x45, 0x00]), None);
        assert_eq!(decode_jst([0xC0, 0x79, 0x24, 0x00, 0x00]), None);
    }

    #[test]
    fn crc_of_an_intact_section_is_zero() {
        // A PAT written by ffmpeg: TSID 1, program 1 on PID 0x1000.
        let pat = [
            0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00, 0x00, 0x01, 0xF0, 0x00, 0x2A, 0xB1,
            0x04, 0xB2,
        ];
        assert_eq!(crc32(&pat), 0);
        let parsed = parse_pat(&pat).unwrap();
        assert_eq!(
            parsed.programs,
            vec![PatProgram {
                number: 1,
                pmt_pid: Pid::new(0x1000)
            }]
        );
    }

    #[test]
    fn reassembles_a_section_split_across_packets() {
        let pat = [
            0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00, 0x00, 0x01, 0xF0, 0x00, 0x2A, 0xB1,
            0x04, 0xB2,
        ];
        let mut a = SectionAssembler::default();
        let mut out = Vec::new();
        let first = [&[0u8][..], &pat[..5]].concat();
        a.push(&first, true, &mut out);
        assert!(out.is_empty());
        let second = [&pat[5..], &[0xFF; 20][..]].concat();
        a.push(&second, false, &mut out);
        assert_eq!(out, vec![pat.to_vec()]);
    }
}
