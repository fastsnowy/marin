//! CtrlCmd encoding, written apart from marin's client so that one checks the other.

pub fn string(text: &str) -> Vec<u8> {
    let units = text.encode_utf16().chain([0]);
    structure(&[units.flat_map(u16::to_le_bytes).collect::<Vec<u8>>()])
}

pub fn vector(items: &[Vec<u8>]) -> Vec<u8> {
    let count = (items.len() as i32).to_le_bytes().to_vec();
    structure(&[count, items.concat()])
}

pub fn structure(fields: &[Vec<u8>]) -> Vec<u8> {
    let fields = fields.concat();
    let mut out = ((fields.len() + 4) as i32).to_le_bytes().to_vec();
    out.extend(fields);
    out
}

/// An optional struct: an empty block when absent.
pub fn optional(fields: Option<Vec<Vec<u8>>>) -> Vec<u8> {
    structure(&fields.unwrap_or_default())
}

pub fn u16s(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// A `SYSTEMTIME` in Japan time.
pub fn system_time(unix_ms: i64) -> Vec<u8> {
    let time = jiff::Timestamp::from_millisecond(unix_ms).expect("a time jiff can hold");
    let t = jiff::tz::Offset::constant(9).to_datetime(time);
    let small = [
        t.month(),
        t.weekday().to_sunday_zero_offset(),
        t.day(),
        t.hour(),
        t.minute(),
        t.second(),
    ];
    let mut fields = vec![t.year() as u16];
    fields.extend(small.map(|v| v as u16));
    fields.push(t.millisecond() as u16);
    u16s(&fields)
}

/// A response: result code, body length, body.
pub fn response(code: i32, body: &[u8]) -> Vec<u8> {
    let len = body.len() as i32;
    [&code.to_le_bytes(), &len.to_le_bytes(), body].concat()
}
