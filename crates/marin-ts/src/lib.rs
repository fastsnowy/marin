//! MPEG-TS parsing for marin: a streaming parser that turns arbitrary byte chunks into typed
//! events (PAT, PMT, PES starts, ARIB TOT), and an index that maps a video PTS to a byte offset
//! and to broadcast time.
//!
//! Offsets are byte offsets in the stream as fed to [`TsParser`], so they line up with the logical
//! offsets of the disk ring buffer when both see the same bytes.

pub mod fixture;
mod index;
mod packet;
mod parser;
mod psi;
pub mod seek;

pub use index::{IndexEntry, StreamIndex, TimeAnchor};
pub use packet::{PACKET_LEN, Packet, SYNC_BYTE};
pub use parser::{Pes, TsEvent, TsParser};
pub use psi::{
    ElementaryStream, Pat, PatProgram, Pmt, StreamKind, Tot, VideoCodec, decode_jst, encode_jst,
};

/// 13-bit packet identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pid(u16);

impl Pid {
    pub const PAT: Pid = Pid(0x0000);
    /// ARIB TDT/TOT.
    pub const TOT: Pid = Pid(0x0014);
    pub const NULL: Pid = Pid(0x1FFF);

    pub const fn new(value: u16) -> Self {
        Self(value & 0x1FFF)
    }

    pub const fn value(self) -> u16 {
        self.0
    }
}
