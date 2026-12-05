//! DRCS (gaiji) patterns from 1-byte (0x30) and 2-byte (0x31) DRCS data units
//! (ARIB STD-B24 Volume 1 Part 2 Chapter 6).

use std::collections::HashMap;
use std::sync::Arc;

use crate::Drcs;

/// A DRCS character: the set (0 is the 2-byte DRCS-0, 1..=15 the 1-byte DRCS-1..15) and its code
/// with the high bits dropped (one byte for DRCS-1..15, two for DRCS-0).
pub(crate) type DrcsKey = (u8, u16);

pub(crate) type DrcsMap = HashMap<DrcsKey, Arc<Drcs>>;

/// Adds the patterns of one DRCS data unit to `map`, up to the first malformed one.
pub(crate) fn parse(data: &[u8], two_byte: bool, map: &mut DrcsMap) {
    let Some((&codes, mut rest)) = data.split_first() else {
        return;
    };
    for _ in 0..codes {
        let [hi, lo, fonts, tail @ ..] = rest else {
            return;
        };
        rest = tail;
        let key = if two_byte {
            (0, u16::from_be_bytes([*hi, *lo]) & 0x7F7F)
        } else {
            // The high byte names the set by its final byte, 0x41 for DRCS-1 up to 0x4F.
            (hi & 0x0F, u16::from(lo & 0x7F))
        };
        let mut pattern = None;
        for _ in 0..*fonts {
            let Some((font, tail)) = font(rest) else {
                return;
            };
            rest = tail;
            pattern = pattern.or(font);
        }
        // A 1-byte code must name one of DRCS-1..15.
        let named = two_byte || key.0 != 0;
        if let Some(p) = pattern
            && named
        {
            map.insert(key, Arc::new(p));
        }
    }
}

/// One font of a character: its pattern if it is a bitmap (mode 0000 two-level or 0001
/// multi-level), and the bytes after it. Geometric fonts are skipped.
fn font(data: &[u8]) -> Option<(Option<Drcs>, &[u8])> {
    let (&id_mode, rest) = data.split_first()?;
    if id_mode & 0x0F > 0b0001 {
        let [_x, _y, hi, lo, rest @ ..] = rest else {
            return None;
        };
        let rest = rest.get(usize::from(u16::from_be_bytes([*hi, *lo]))..)?;
        return Some((None, rest));
    }
    let [depth, width, height, rest @ ..] = rest else {
        return None;
    };
    let levels = u32::from(*depth) + 2;
    let bits = 32 - (levels - 1).leading_zeros();
    let pixels = usize::from(*width) * usize::from(*height);
    let (bitmap, rest) = rest.split_at_checked((pixels * bits as usize).div_ceil(8))?;
    if pixels == 0 {
        return Some((None, rest));
    }
    let alpha = (0..pixels)
        .map(|i| {
            let v = (0..bits).fold(0u32, |v, b| {
                let bit = i * bits as usize + b as usize;
                v << 1 | u32::from(bitmap[bit / 8] >> (7 - bit % 8) & 1)
            });
            (v.min(levels - 1) * 255 / (levels - 1)) as u8
        })
        .collect();
    let drcs = Drcs {
        width: *width,
        height: *height,
        alpha,
    };
    Some((Some(drcs), rest))
}
