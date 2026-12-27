//! Renames the looped file's programme to the tuned service, as clients look for it in the PAT.

use crate::ts::PACKET;

#[derive(Default)]
pub struct Retarget {
    pmt_pid: Option<u16>,
}

impl Retarget {
    /// Rewrites the whole packets in `packets`. Tables longer than one packet pass unchanged.
    pub fn apply(&mut self, packets: &mut [u8], service: u16) {
        for packet in packets.as_chunks_mut::<PACKET>().0 {
            let pid = u16::from_be_bytes([packet[1] & 0x1f, packet[2]]);
            if pid != 0 && Some(pid) != self.pmt_pid {
                continue;
            }
            let Some(section) = section(packet) else {
                continue;
            };
            let body = section.len() - 4;
            if pid == 0 {
                let programs = section[8..body].as_chunks_mut::<4>().0;
                if let Some(program) = programs.iter_mut().find(|p| p[..2] != [0, 0]) {
                    program[..2].copy_from_slice(&service.to_be_bytes());
                    self.pmt_pid = Some(u16::from_be_bytes([program[2] & 0x1f, program[3]]));
                }
            } else if section[0] == 2 {
                section[3..5].copy_from_slice(&service.to_be_bytes());
            }
            let crc = crc32(&section[..body]).to_be_bytes();
            section[body..].copy_from_slice(&crc);
        }
    }
}

/// The section starting in this packet, if it also ends there.
fn section(packet: &mut [u8; PACKET]) -> Option<&mut [u8]> {
    let starts = packet[1] & 0x40 != 0;
    let payload = match packet[3] & 0x30 {
        0x10 => 4,
        0x30 => 5 + usize::from(packet[4]),
        _ => return None,
    };
    let start = payload + 1 + usize::from(*packet.get(payload).filter(|_| starts)?);
    let header = packet.get(start..start + 3)?;
    let len = 3 + (usize::from(header[1] & 0x0f) << 8 | usize::from(header[2]));
    packet.get_mut(start..start + len).filter(|s| s.len() >= 12)
}

fn crc32(data: &[u8]) -> u32 {
    data.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte) << 24, |crc, _| {
            let shifted = crc << 1;
            if crc >> 31 == 1 {
                shifted ^ 0x04C1_1DB7
            } else {
                shifted
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(pid: u16, section: &[u8]) -> [u8; PACKET] {
        let mut packet = [0xff; PACKET];
        let [high, low] = pid.to_be_bytes();
        packet[..5].copy_from_slice(&[0x47, 0x40 | high, low, 0x10, 0]);
        packet[5..5 + section.len()].copy_from_slice(section);
        let end = 5 + section.len();
        let crc = crc32(section);
        packet[end..end + 4].copy_from_slice(&crc.to_be_bytes());
        packet
    }

    #[test]
    fn pat_and_pmt_name_the_tuned_service_with_a_valid_crc() {
        let pat = [0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xe1, 0x00];
        let pmt = [2, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0xe1, 0x01, 0xf0, 0];
        let other = [2, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0xe1, 0x01, 0xf0, 0];
        let mut ts = [packet(0, &pat), packet(0x100, &pmt), packet(0x200, &other)].concat();
        Retarget::default().apply(&mut ts, 1024);
        assert_eq!(ts[5 + 8..5 + 10], 1024u16.to_be_bytes());
        assert_eq!(ts[PACKET + 5 + 3..PACKET + 5 + 5], 1024u16.to_be_bytes());
        assert_eq!(ts[2 * PACKET..], packet(0x200, &other));
        for start in [5, PACKET + 5] {
            assert_eq!(crc32(&ts[start..start + 16]), 0);
        }
    }
}
