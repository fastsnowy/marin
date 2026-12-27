//! Cuts an EDCB stream down to one service. EDCB may first send what is left of the service tuned
//! before, and may be set up to send every service of the channel, while marin plays the first
//! programme of the PAT.

use marin_ts::{PACKET_LEN, Packet, PatProgram, Pid, SYNC_BYTE, TsEvent, TsParser};

pub struct ServiceFilter {
    service: u16,
    pending: Vec<u8>,
    synced: bool,
    /// Fed the PAT packets only.
    parser: TsParser,
    pat: PatAction,
    /// A PAT listing the service has been seen.
    started: bool,
    continuity: u8,
}

/// What to do with PAT packets, from the last PAT read.
enum PatAction {
    /// It does not list the service.
    Drop,
    /// It lists the service alone.
    Keep,
    /// It lists other services too; this section takes its place.
    Replace([u8; PAT_SECTION_LEN]),
}

impl ServiceFilter {
    pub fn new(service: u16) -> Self {
        let mut parser = TsParser::new();
        // The parser wants a second packet before it reads the first one; this makes the first
        // PAT the second.
        parser.feed(&null_packet(), &mut Vec::new());
        Self { service, pending: Vec::new(), synced: false, parser, pat: PatAction::Drop, started: false, continuity: 0 }
    }

    pub fn started(&self) -> bool {
        self.started
    }

    /// Takes in the next bytes and returns the packets of the service they complete.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(chunk);
        let buf = std::mem::take(&mut self.pending);
        let mut out = Vec::with_capacity(buf.len());
        let mut at = 0;
        while let Some(packet) = buf[at..].first_chunk::<PACKET_LEN>() {
            if packet[0] != SYNC_BYTE {
                self.synced = false;
            }
            if !self.synced {
                let Some(skip) = find_packet(&buf[at..]) else {
                    at = buf.len() - PACKET_LEN;
                    break;
                };
                at += skip;
                self.synced = true;
                continue;
            }
            self.packet(packet, &mut out);
            at += PACKET_LEN;
        }
        self.pending = buf[at..].to_vec();
        out
    }

    fn packet(&mut self, raw: &[u8; PACKET_LEN], out: &mut Vec<u8>) {
        let Some(pat) = Packet::parse(raw).filter(|p| p.pid == Pid::PAT) else {
            if self.started {
                out.extend_from_slice(raw);
            }
            return;
        };
        self.read_pat(raw);
        match &self.pat {
            PatAction::Drop => {}
            PatAction::Keep => out.extend_from_slice(raw),
            PatAction::Replace(section) => {
                if pat.payload_unit_start {
                    let mut packet = [0xFF; PACKET_LEN];
                    packet[..5].copy_from_slice(&[SYNC_BYTE, 0x40, 0x00, 0x10 | self.continuity, 0x00]);
                    packet[5..5 + PAT_SECTION_LEN].copy_from_slice(section);
                    out.extend_from_slice(&packet);
                    self.continuity = (self.continuity + 1) & 0x0F;
                }
            }
        }
    }

    fn read_pat(&mut self, raw: &[u8; PACKET_LEN]) {
        let mut events = Vec::new();
        self.parser.feed(raw, &mut events);
        for event in events {
            let TsEvent::Pat(pat) = event else { continue };
            self.pat = match pat.programs.iter().find(|p| p.number == self.service) {
                None => PatAction::Drop,
                Some(_) if pat.programs.len() == 1 => PatAction::Keep,
                Some(program) => PatAction::Replace(pat_section(pat.transport_stream_id, program)),
            };
            self.started |= !matches!(self.pat, PatAction::Drop);
        }
    }
}

/// Where a packet starts in `buf`, confirmed by the sync byte of the one after it.
fn find_packet(buf: &[u8]) -> Option<usize> {
    (0..buf.len().saturating_sub(PACKET_LEN)).find(|&i| buf[i] == SYNC_BYTE && buf[i + PACKET_LEN] == SYNC_BYTE)
}

fn null_packet() -> [u8; PACKET_LEN] {
    let mut packet = [0xFF; PACKET_LEN];
    packet[..4].copy_from_slice(&[SYNC_BYTE, 0x1F, 0xFF, 0x10]);
    packet
}

/// Table id and length, 5 bytes of header, one programme and the CRC.
const PAT_SECTION_LEN: usize = 3 + 5 + 4 + 4;

fn pat_section(transport_stream_id: u16, program: &PatProgram) -> [u8; PAT_SECTION_LEN] {
    let [tsid_hi, tsid_lo] = transport_stream_id.to_be_bytes();
    let [number_hi, number_lo] = program.number.to_be_bytes();
    let [pid_hi, pid_lo] = program.pmt_pid.value().to_be_bytes();
    let mut section = [0; PAT_SECTION_LEN];
    section[..12].copy_from_slice(&[
        0x00,
        0xB0,
        (PAT_SECTION_LEN - 3) as u8,
        tsid_hi,
        tsid_lo,
        0xC1,
        0x00,
        0x00,
        number_hi,
        number_lo,
        0xE0 | pid_hi,
        pid_lo,
    ]);
    let crc = crc32(&section[..12]);
    section[12..].copy_from_slice(&crc.to_be_bytes());
    section
}

/// CRC-32/MPEG-2.
fn crc32(data: &[u8]) -> u32 {
    data.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte) << 24, |crc, _| if crc & 0x8000_0000 != 0 { crc << 1 ^ 0x04C1_1DB7 } else { crc << 1 })
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use marin_ts::Pat;

    use super::*;

    /// A packet of `pid` filled with `fill`.
    pub(crate) fn data_packet(pid: u16, fill: u8) -> Vec<u8> {
        let mut packet = vec![fill; PACKET_LEN];
        packet[..4].copy_from_slice(&[SYNC_BYTE, (pid >> 8) as u8, pid as u8, 0x10]);
        packet
    }

    /// The packets of a PAT listing `programs` as (service id, PMT PID), after the NIT pointer.
    pub(crate) fn pat_packets(programs: &[(u16, u16)]) -> Vec<u8> {
        let mut section = vec![0x00, 0, 0, 0x7F, 0xE1, 0xC1, 0x00, 0x00, 0x00, 0x00, 0xE0, 0x10];
        for (number, pid) in programs {
            section.extend_from_slice(&number.to_be_bytes());
            section.extend_from_slice(&(0xE000 | pid).to_be_bytes());
        }
        let length = section.len() + 4 - 3;
        section[1] = 0xB0 | (length >> 8) as u8;
        section[2] = length as u8;
        section.extend_from_slice(&crc32(&section).to_be_bytes());
        section.insert(0, 0x00);
        let mut out = Vec::new();
        for (i, payload) in section.chunks(PACKET_LEN - 4).enumerate() {
            let mut packet = data_packet(0, 0xFF);
            packet[1] = if i == 0 { 0x40 } else { 0x00 };
            packet[3] = 0x10 | i as u8;
            packet[4..4 + payload.len()].copy_from_slice(payload);
            out.extend(packet);
        }
        out
    }

    fn pats(ts: &[u8]) -> Vec<Pat> {
        let mut events = Vec::new();
        TsParser::new().feed(ts, &mut events);
        events.into_iter().filter_map(|e| if let TsEvent::Pat(pat) = e { Some(pat) } else { None }).collect()
    }

    fn filtered(service: u16, ts: &[u8], chunk: usize) -> Vec<u8> {
        let mut filter = ServiceFilter::new(service);
        ts.chunks(chunk).flat_map(|c| filter.push(c)).collect()
    }

    #[test]
    fn what_comes_before_the_pat_of_the_service_is_dropped() {
        let stale = [pat_packets(&[(101, 0x100)]), data_packet(0x111, 1), data_packet(0x112, 2)].concat();
        let wanted = [pat_packets(&[(1024, 0x1F0)]), data_packet(0x111, 3), data_packet(0x112, 4)].concat();
        let mut filter = ServiceFilter::new(1024);
        assert!(filter.push(&stale).is_empty());
        assert!(!filter.started());
        assert!(filter.push(&wanted) == wanted, "a PAT with the service alone passes unchanged");
        assert!(filter.started());
    }

    #[test]
    fn a_pat_of_several_services_lists_only_the_wanted_one_afterwards() {
        let one_packet = [(1024, 0x1F0), (1025, 0x2F0), (1408, 0x1FC8)];
        let two_packets: Vec<(u16, u16)> = (0..60).map(|i| (1000 + i, 0x100 + i)).collect();
        for (programs, service, pmt_pid) in [(&one_packet[..], 1025, 0x2F0), (&two_packets[..], 1024, 0x118)] {
            let pat = pat_packets(programs);
            let body = [data_packet(0x111, 1), data_packet(0x112, 2)].concat();
            let ts = [pat.clone(), body.clone(), pat, body.clone()].concat();
            let out = filtered(service, &ts, ts.len());
            let pats = pats(&out);
            assert_eq!(pats.len(), 1, "the same PAT throughout");
            assert_eq!(pats[0].transport_stream_id, 0x7FE1);
            assert_eq!(pats[0].programs, [PatProgram { number: service, pmt_pid: Pid::new(pmt_pid) }]);
            let rest: Vec<u8> = out.as_chunks::<PACKET_LEN>().0.iter().filter(|p| Packet::parse(p).unwrap().pid != Pid::PAT).flatten().copied().collect();
            assert!(rest.ends_with(&[body.clone(), body].concat()), "every other packet passes");
        }
    }

    #[test]
    fn chunks_need_not_line_up_with_packets() {
        let pat = pat_packets(&[(1024, 0x1F0), (1025, 0x2F0)]);
        let ts = [pat.clone(), data_packet(0x111, 1), pat, data_packet(0x111, 2), data_packet(0x112, 3)].concat();
        let whole = filtered(1024, &ts, ts.len());
        assert_eq!(whole.len(), ts.len());
        for chunk in [1, 100, 187, 189, 500] {
            assert!(filtered(1024, &ts, chunk) == whole, "{chunk}");
        }
        let cut = [&data_packet(0x111, 9)[70..], &ts].concat();
        assert!(filtered(1024, &cut, 500) == whole, "a stream may start inside a packet");
    }

    #[test]
    fn a_pat_without_the_service_is_left_out_once_started() {
        let ours = pat_packets(&[(1024, 0x1F0)]);
        let ts = [ours.clone(), pat_packets(&[(101, 0x100)]), data_packet(0x111, 1), ours].concat();
        let pats = pats(&filtered(1024, &ts, ts.len()));
        assert!(pats.iter().all(|p| p.programs[0].number == 1024), "{pats:?}");
    }
}
