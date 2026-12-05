//! The layers around the 8-unit code: PES data, caption data group, caption management or
//! statement data, data units (ARIB STD-B24 Volume 1 Part 3 Chapter 9).
//!
//! The data group CRC_16 is not checked. The length fields already reject truncated input, and no
//! reference stream is at hand to pin down the CRC variant, so a mismatch would silently drop every
//! real caption.

/// `data_identifier` of synchronized PES, which captions use.
const SYNCHRONIZED_PES: u8 = 0x80;
const PRIVATE_STREAM_ID: u8 = 0xFF;
const UNIT_SEPARATOR: u8 = 0x1F;

pub(crate) enum DataGroup<'a> {
    Management {
        /// Data group A (0) or B (1). A switch between them starts a new caption set.
        group: u8,
        languages: Vec<LanguageInfo>,
        units: &'a [u8],
    },
    Statement {
        language: u8,
        units: &'a [u8],
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LanguageInfo {
    pub tag: u8,
    pub code: [u8; 3],
    /// `Format`: the writing format plus one, so 8 is SWF 7 (960x540 horizontal).
    pub format: u8,
    /// `TCS`: 0 is the 8-unit code; 1 is UCS, which this decoder does not read.
    pub tcs: u8,
}

pub(crate) fn parse(payload: &[u8]) -> Option<DataGroup<'_>> {
    let [identifier, stream_id, header_len, rest @ ..] = payload else {
        return None;
    };
    if *identifier != SYNCHRONIZED_PES || *stream_id != PRIVATE_STREAM_ID {
        return None;
    }
    let group = rest.get(usize::from(header_len & 0x0F)..)?;
    let [id_version, _link, _last_link, size_hi, size_lo, rest @ ..] = group else {
        return None;
    };
    let data = rest.get(..usize::from(u16::from_be_bytes([*size_hi, *size_lo])))?;
    let id = id_version >> 2;
    match id & 0x0F {
        0 => management(id >> 5 & 1, data),
        n @ 1..=8 => Some(DataGroup::Statement {
            language: n - 1,
            units: statement(data)?,
        }),
        _ => None,
    }
}

fn management(group: u8, data: &[u8]) -> Option<DataGroup<'_>> {
    let tmd = data.first()? >> 6;
    let mut at = if tmd == 0b10 { 6 } else { 1 };
    let count = *data.get(at)?;
    at += 1;
    let mut languages = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let tag_dmf = *data.get(at)?;
        let dmf = tag_dmf & 0x0F;
        at += if matches!(dmf, 0b1100..=0b1110) { 2 } else { 1 };
        let code: [u8; 3] = data.get(at..at + 3)?.try_into().ok()?;
        let format_tcs = *data.get(at + 3)?;
        at += 4;
        languages.push(LanguageInfo {
            tag: tag_dmf >> 5,
            code,
            format: format_tcs >> 4,
            tcs: format_tcs >> 2 & 0x03,
        });
    }
    Some(DataGroup::Management {
        group,
        languages,
        units: unit_loop(data.get(at..)?)?,
    })
}

fn statement(data: &[u8]) -> Option<&[u8]> {
    let tmd = data.first()? >> 6;
    let at = if matches!(tmd, 0b01 | 0b10) { 6 } else { 1 };
    unit_loop(data.get(at..)?)
}

fn unit_loop(data: &[u8]) -> Option<&[u8]> {
    let [a, b, c, rest @ ..] = data else {
        return None;
    };
    rest.get(..u32::from_be_bytes([0, *a, *b, *c]) as usize)
}

/// A data unit: `data_unit_parameter` and its bytes. Statement body is 0x20, 1-byte DRCS 0x30,
/// 2-byte DRCS 0x31.
pub(crate) struct DataUnit<'a> {
    pub parameter: u8,
    pub data: &'a [u8],
}

/// The data units in a loop, up to the first one that is malformed or truncated.
pub(crate) fn data_units(mut units: &[u8]) -> impl Iterator<Item = DataUnit<'_>> {
    std::iter::from_fn(move || {
        let [UNIT_SEPARATOR, parameter, a, b, c, rest @ ..] = units else {
            return None;
        };
        let len = u32::from_be_bytes([0, *a, *b, *c]) as usize;
        let (data, next) = rest.split_at_checked(len)?;
        units = next;
        Some(DataUnit {
            parameter: *parameter,
            data,
        })
    })
}
