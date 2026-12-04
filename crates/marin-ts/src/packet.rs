use marin_core::Pts90k;

use crate::Pid;

pub const PACKET_LEN: usize = 188;
pub const SYNC_BYTE: u8 = 0x47;

/// One 188-byte transport packet, borrowed from the input.
#[derive(Clone, Copy, Debug)]
pub struct Packet<'a> {
    pub pid: Pid,
    pub payload_unit_start: bool,
    /// `random_access_indicator` from the adaptation field.
    pub random_access: bool,
    /// The 90 kHz base of the PCR; the 27 MHz extension is dropped so it shares the PTS clock.
    pub pcr: Option<Pts90k>,
    pub payload: &'a [u8],
}

impl<'a> Packet<'a> {
    /// `None` for a packet with no sync byte, with `transport_error_indicator` set, or with an
    /// adaptation field that runs past the end of the packet.
    pub fn parse(b: &'a [u8; PACKET_LEN]) -> Option<Self> {
        if b[0] != SYNC_BYTE || b[1] & 0x80 != 0 {
            return None;
        }
        let control = (b[3] >> 4) & 0x3;
        let mut random_access = false;
        let mut pcr = None;
        let mut start = 4;
        if control & 0x2 != 0 {
            let len = usize::from(b[4]);
            start = 5 + len;
            if start > PACKET_LEN {
                return None;
            }
            if len > 0 {
                let flags = b[5];
                random_access = flags & 0x40 != 0;
                if flags & 0x10 != 0 && len >= 7 {
                    let base = u64::from(b[6]) << 25
                        | u64::from(b[7]) << 17
                        | u64::from(b[8]) << 9
                        | u64::from(b[9]) << 1
                        | u64::from(b[10]) >> 7;
                    pcr = Some(Pts90k::new(base));
                }
            }
        }
        let payload: &[u8] = if control & 0x1 != 0 { &b[start..] } else { &[] };
        Some(Packet {
            pid: Pid::new(u16::from_be_bytes([b[1], b[2]])),
            payload_unit_start: b[1] & 0x40 != 0,
            random_access,
            pcr,
            payload,
        })
    }
}
