//! Types shared by every marin crate. Kept dependency-free so the UI, media, TS and image crates
//! agree on one shape for time and pictures.

pub mod chapter;
pub mod title;

use std::time::Duration;

/// MPEG-TS presentation timestamp: 90 kHz ticks, 33 bits, wraps about every 26.5 hours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pts90k(u64);

impl Pts90k {
    pub const BITS: u32 = 33;
    pub const MASK: u64 = (1 << Self::BITS) - 1;
    pub const HZ: u64 = 90_000;

    pub const fn new(ticks: u64) -> Self {
        Self(ticks & Self::MASK)
    }

    pub const fn ticks(self) -> u64 {
        self.0
    }

    /// Signed distance `self - earlier`, taking the shorter way around the 33-bit wrap.
    pub fn since(self, earlier: Pts90k) -> i64 {
        let d = self.0.wrapping_sub(earlier.0) & Self::MASK;
        if d > Self::MASK / 2 { d as i64 - (1i64 << Self::BITS) } else { d as i64 }
    }

    pub fn add_ticks(self, ticks: i64) -> Self {
        Self::new(self.0.wrapping_add(ticks as u64))
    }

    pub fn ticks_to_duration(ticks: i64) -> Duration {
        Duration::from_nanos(ticks.unsigned_abs() * 1_000_000_000 / Self::HZ)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMatrix {
    Bt709,
    Bt601,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorRange {
    /// Y 16..=235, C 16..=240. Broadcast default.
    Limited,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorInfo {
    pub matrix: ColorMatrix,
    pub range: ColorRange,
}

impl ColorInfo {
    pub const BROADCAST_HD: ColorInfo = ColorInfo { matrix: ColorMatrix::Bt709, range: ColorRange::Limited };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plane {
    pub data: Vec<u8>,
    pub stride: usize,
}

/// One decoded picture in planar YUV 4:2:0 (Y full size, U and V at half width and height).
/// Display width is `width * sar.0 / sar.1`; ISDB-T HD is 1440x1080 with SAR 4:3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoFrame {
    pub pts: Pts90k,
    pub width: u32,
    pub height: u32,
    pub sar: (u32, u32),
    pub color: ColorInfo,
    pub planes: [Plane; 3],
}

impl VideoFrame {
    pub fn display_width(&self) -> u32 {
        (self.width as u64 * self.sar.0 as u64 / self.sar.1.max(1) as u64) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_crosses_the_33_bit_wrap() {
        let before = Pts90k::new(Pts90k::MASK - 9);
        let after = before.add_ticks(20);
        assert_eq!(after.ticks(), 10);
        assert_eq!(after.since(before), 20);
        assert_eq!(before.since(after), -20);
    }

    #[test]
    fn isdb_hd_displays_at_1920() {
        let p = Plane { data: vec![], stride: 0 };
        let f = VideoFrame { pts: Pts90k::new(0), width: 1440, height: 1080, sar: (4, 3), color: ColorInfo::BROADCAST_HD, planes: [p.clone(), p.clone(), p] };
        assert_eq!(f.display_width(), 1920);
    }
}
