use std::collections::HashMap;

use marin_core::Pts90k;

use crate::Pid;
use crate::packet::{PACKET_LEN, Packet, SYNC_BYTE};
use crate::psi::{self, Pat, Pmt, SectionAssembler, StreamKind, Tot, VideoCodec};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TsEvent {
    /// Emitted when the PAT first appears or changes.
    Pat(Pat),
    /// Emitted when the followed program's PMT first appears or changes.
    Pmt(Pmt),
    Pes(Pes),
    /// Emitted at the first PCR after the TOT, so its system clock can be interpolated.
    Tot(Tot),
}

/// The start of one PES packet on a stream listed in the PMT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pes {
    pub pid: Pid,
    /// Byte offset of the transport packet that starts this PES.
    pub offset: u64,
    pub pts: Option<Pts90k>,
    pub dts: Option<Pts90k>,
    /// Decoding can start here: the packet set `random_access_indicator`, or the video payload
    /// opens with a sequence header, GOP header or I picture (MPEG-2), or an IDR or SPS (H.264,
    /// HEVC).
    pub random_access: bool,
}

/// Streaming TS parser. Feed it chunks of any size; packets may straddle chunks.
///
/// It follows the first program in the PAT, which is the only one in a Mirakurun service stream.
pub struct TsParser {
    pending: Vec<u8>,
    /// Stream offset of `pending[0]`.
    offset: u64,
    synced: bool,
    pat: SectionAssembler,
    last_pat: Option<Pat>,
    /// The section behind `last_pat`, kept to re-send to a demuxer that starts mid-stream.
    pat_section: Vec<u8>,
    tot: SectionAssembler,
    /// TOTs waiting for the next PCR.
    tots: Vec<(u64, jiff::Timestamp)>,
    program: Option<Program>,
    sections: Vec<Vec<u8>>,
}

struct Program {
    number: u16,
    pmt_pid: Pid,
    pmt: SectionAssembler,
    last_pmt: Option<Pmt>,
    pmt_section: Vec<u8>,
    streams: HashMap<Pid, Stream>,
    pcr_pid: Option<Pid>,
    last_pcr: Option<(u64, Pts90k)>,
}

struct Stream {
    kind: StreamKind,
    header: Option<PendingHeader>,
}

/// The first bytes of a PES, kept until the header is complete.
struct PendingHeader {
    offset: u64,
    random_access: bool,
    bytes: Vec<u8>,
}

/// A PES header is at most 9 + 255 bytes.
const MAX_PES_HEADER: usize = 9 + 255;

impl Default for TsParser {
    fn default() -> Self {
        Self::starting_at(0)
    }
}

impl TsParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// A parser whose first fed byte sits at `offset`, for reading from the middle of a buffer.
    pub fn starting_at(offset: u64) -> Self {
        Self {
            pending: Vec::new(),
            offset,
            synced: false,
            pat: SectionAssembler::default(),
            last_pat: None,
            pat_section: Vec::new(),
            tot: SectionAssembler::default(),
            tots: Vec::new(),
            program: None,
            sections: Vec::new(),
        }
    }

    /// Parses `chunk` and appends the events it completes to `events`.
    pub fn feed(&mut self, chunk: &[u8], events: &mut Vec<TsEvent>) {
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(chunk);
        let mut pos = 0;
        while buf.len() - pos >= PACKET_LEN {
            if !self.synced {
                match find_sync(&buf[pos..]) {
                    Ok(skip) => {
                        pos += skip;
                        self.synced = true;
                    }
                    Err(skip) => {
                        pos += skip;
                        break;
                    }
                }
            }
            let packet: &[u8; PACKET_LEN] = buf[pos..pos + PACKET_LEN].try_into().unwrap();
            if packet[0] != SYNC_BYTE {
                self.lose_sync();
                continue;
            }
            self.packet(packet, self.offset + pos as u64, events);
            pos += PACKET_LEN;
        }
        buf.drain(..pos);
        self.offset += pos as u64;
        self.pending = buf;
    }

    fn lose_sync(&mut self) {
        self.synced = false;
        self.pat.reset();
        self.tot.reset();
        if let Some(p) = &mut self.program {
            p.pmt.reset();
            p.streams.values_mut().for_each(|s| s.header = None);
            p.last_pcr = None;
        }
    }

    fn packet(&mut self, raw: &[u8; PACKET_LEN], offset: u64, events: &mut Vec<TsEvent>) {
        let Some(p) = Packet::parse(raw) else { return };
        if let (Some(program), Some(pcr)) = (&mut self.program, p.pcr)
            && program.pcr_pid == Some(p.pid)
        {
            if let Some((prev_offset, prev_pcr)) = program.last_pcr {
                for (tot_offset, time) in self.tots.drain(..) {
                    let stc = interpolate(prev_offset, prev_pcr, offset, pcr, tot_offset);
                    events.push(TsEvent::Tot(Tot {
                        offset: tot_offset,
                        time,
                        stc: Some(stc),
                    }));
                }
            }
            program.last_pcr = Some((offset, pcr));
        }

        let mut sections = std::mem::take(&mut self.sections);
        if p.pid == Pid::PAT {
            self.pat
                .push(p.payload, p.payload_unit_start, &mut sections);
            for s in sections.drain(..) {
                self.on_pat(&s, events);
            }
        } else if p.pid == Pid::TOT {
            self.tot
                .push(p.payload, p.payload_unit_start, &mut sections);
            for s in sections.drain(..) {
                if let Some(time) = psi::parse_tot_time(&s) {
                    self.on_tot(offset, time, events);
                }
            }
        } else if let Some(program) = &mut self.program {
            if p.pid == program.pmt_pid {
                program
                    .pmt
                    .push(p.payload, p.payload_unit_start, &mut sections);
                for s in sections.drain(..) {
                    program.on_pmt(&s, events);
                }
            } else if let Some(stream) = program.streams.get_mut(&p.pid) {
                stream.on_packet(p, offset, events);
            }
        }
        self.sections = sections;
    }

    fn on_pat(&mut self, section: &[u8], events: &mut Vec<TsEvent>) {
        let Some(pat) = psi::parse_pat(section) else {
            return;
        };
        if self.last_pat.as_ref() == Some(&pat) {
            return;
        }
        let first = pat.programs.first().copied();
        let same = matches!((&self.program, first), (Some(p), Some(f)) if p.number == f.number && p.pmt_pid == f.pmt_pid);
        if !same {
            self.program = first.map(|f| Program {
                number: f.number,
                pmt_pid: f.pmt_pid,
                pmt: SectionAssembler::default(),
                last_pmt: None,
                pmt_section: Vec::new(),
                streams: HashMap::new(),
                pcr_pid: None,
                last_pcr: None,
            });
        }
        events.push(TsEvent::Pat(pat.clone()));
        self.last_pat = Some(pat);
        self.pat_section = section.to_vec();
    }

    /// The current PAT and the followed program's PMT as TS packets, or nothing until both have
    /// been seen. A demuxer that starts reading mid-stream drops every packet until these repeat;
    /// putting them first lets it use the first packets it reads.
    pub fn psi_packets(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(program) = &self.program
            && !self.pat_section.is_empty()
            && !program.pmt_section.is_empty()
        {
            psi::section_packets(Pid::PAT, &self.pat_section, &mut out);
            psi::section_packets(program.pmt_pid, &program.pmt_section, &mut out);
        }
        out
    }

    fn on_tot(&mut self, offset: u64, time: jiff::Timestamp, events: &mut Vec<TsEvent>) {
        if self.program.as_ref().is_some_and(|p| p.last_pcr.is_some()) {
            self.tots.push((offset, time));
        } else {
            events.push(TsEvent::Tot(Tot {
                offset,
                time,
                stc: None,
            }));
        }
    }
}

impl Program {
    fn on_pmt(&mut self, section: &[u8], events: &mut Vec<TsEvent>) {
        let Some(pmt) = psi::parse_pmt(section) else {
            return;
        };
        if pmt.program != self.number || self.last_pmt.as_ref() == Some(&pmt) {
            return;
        }
        self.streams = pmt
            .streams
            .iter()
            .filter(|s| s.kind.is_pes())
            .map(|s| {
                (
                    s.pid,
                    Stream {
                        kind: s.kind,
                        header: None,
                    },
                )
            })
            .collect();
        if self.pcr_pid != Some(pmt.pcr_pid) {
            self.pcr_pid = Some(pmt.pcr_pid);
            self.last_pcr = None;
        }
        events.push(TsEvent::Pmt(pmt.clone()));
        self.last_pmt = Some(pmt);
        self.pmt_section = section.to_vec();
    }
}

impl Stream {
    fn on_packet(&mut self, p: Packet<'_>, offset: u64, events: &mut Vec<TsEvent>) {
        if p.payload_unit_start {
            self.header = Some(PendingHeader {
                offset,
                random_access: p.random_access,
                bytes: p.payload.to_vec(),
            });
        } else if let Some(h) = &mut self.header {
            h.bytes.extend_from_slice(p.payload);
        } else {
            return;
        }
        let Some(h) = &self.header else { return };
        match parse_pes_header(&h.bytes) {
            Header::Incomplete if h.bytes.len() < MAX_PES_HEADER => return,
            Header::Incomplete | Header::Invalid => {}
            Header::Complete {
                pts,
                dts,
                payload_start,
            } => {
                let codec_says = match self.kind {
                    StreamKind::Video(codec) => {
                        starts_random_access(codec, &h.bytes[payload_start..])
                    }
                    _ => false,
                };
                events.push(TsEvent::Pes(Pes {
                    pid: p.pid,
                    offset: h.offset,
                    pts,
                    dts,
                    random_access: h.random_access || codec_says,
                }));
            }
        }
        self.header = None;
    }
}

/// `Ok(n)`: a packet starts `n` bytes in, confirmed by a second sync byte one packet later.
/// `Err(n)`: no confirmed start yet; drop `n` bytes and wait for more data.
fn find_sync(buf: &[u8]) -> Result<usize, usize> {
    for (i, _) in buf.iter().enumerate().filter(|&(_, &b)| b == SYNC_BYTE) {
        match buf.get(i + PACKET_LEN) {
            Some(&SYNC_BYTE) => return Ok(i),
            Some(_) => {}
            None => return Err(i),
        }
    }
    Err(buf.len())
}

/// The system clock at byte `at`, linear between two PCRs (ISO 13818-1 2.4.2.2).
fn interpolate(o0: u64, p0: Pts90k, o1: u64, p1: Pts90k, at: u64) -> Pts90k {
    let span = o1 as i128 - o0 as i128;
    let ticks = p1.since(p0);
    if span <= 0 || ticks <= 0 {
        return p0;
    }
    let delta = (at as i128 - o0 as i128) * ticks as i128 / span;
    p0.add_ticks(delta as i64)
}

enum Header {
    Incomplete,
    Invalid,
    Complete {
        pts: Option<Pts90k>,
        dts: Option<Pts90k>,
        payload_start: usize,
    },
}

fn parse_pes_header(b: &[u8]) -> Header {
    if b.len() < 6 {
        return Header::Incomplete;
    }
    if b[..3] != [0, 0, 1] {
        return Header::Invalid;
    }
    // Stream IDs with no optional header: program_stream_map, padding, private_stream_2, ECM,
    // EMM, DSM-CC, H.222.1 type E, program_stream_directory.
    if matches!(b[3], 0xBC | 0xBE | 0xBF | 0xF0 | 0xF1 | 0xF2 | 0xF8 | 0xFF) {
        return Header::Complete {
            pts: None,
            dts: None,
            payload_start: 6,
        };
    }
    if b.len() < 9 {
        return Header::Incomplete;
    }
    if b[6] & 0xC0 != 0x80 {
        return Header::Invalid;
    }
    let flags = b[7] >> 6;
    let payload_start = 9 + usize::from(b[8]);
    if b.len() < payload_start {
        return Header::Incomplete;
    }
    let needed = match flags {
        0b10 => 5,
        0b11 => 10,
        _ => 0,
    };
    if usize::from(b[8]) < needed {
        return Header::Invalid;
    }
    let pts = (flags & 0b10 != 0).then(|| read_timestamp(&b[9..14]));
    let dts = (flags == 0b11).then(|| read_timestamp(&b[14..19]));
    Header::Complete {
        pts,
        dts,
        payload_start,
    }
}

fn read_timestamp(b: &[u8]) -> Pts90k {
    Pts90k::new(
        u64::from(b[0] >> 1 & 0x07) << 30
            | u64::from(b[1]) << 22
            | u64::from(b[2] >> 1) << 15
            | u64::from(b[3]) << 7
            | u64::from(b[4] >> 1),
    )
}

/// Looks at the start codes in the first bytes of a video PES payload. Stops at the first
/// picture or slice, since anything after it belongs to that picture.
fn starts_random_access(codec: VideoCodec, payload: &[u8]) -> bool {
    let mut i = 0;
    while i + 4 <= payload.len() {
        if payload[i..i + 3] != [0, 0, 1] {
            i += 1;
            continue;
        }
        let code = payload[i + 3];
        let verdict = match codec {
            VideoCodec::Mpeg2 => match code {
                0xB3 | 0xB8 => Some(true),
                // picture_coding_type 1 is an I picture.
                0x00 => Some(payload.get(i + 5).is_some_and(|b| b >> 3 & 0x07 == 1)),
                _ => None,
            },
            VideoCodec::H264 => match code & 0x1F {
                5 | 7 => Some(true),
                1 => Some(false),
                _ => None,
            },
            VideoCodec::Hevc => match code >> 1 & 0x3F {
                16..=21 | 32..=34 => Some(true),
                0..=9 => Some(false),
                _ => None,
            },
        };
        if let Some(v) = verdict {
            return v;
        }
        i += 4;
    }
    false
}
