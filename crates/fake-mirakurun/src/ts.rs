use std::time::Duration;

use bytes::Bytes;
use futures_util::Stream;
use tokio::time::Instant;

pub const PACKET: usize = 188;
const SYNC: u8 = 0x47;
const PCR_HZ: f64 = 27_000_000.0;
const PCR_WRAP: u64 = (1 << 33) * 300;
const CHUNK_PACKETS: usize = 128;

/// A TS file held in memory, trimmed to whole packets, with the byte rate it plays at.
#[derive(Clone)]
pub struct TsSource {
    data: Bytes,
    bytes_per_sec: f64,
}

#[derive(Debug)]
pub enum TsError {
    NotTs,
    NoPcr,
}

impl std::fmt::Display for TsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TsError::NotTs => f.write_str("input is not 188-byte MPEG-TS starting with 0x47"),
            TsError::NoPcr => f.write_str("no PCR span found; pass --bitrate"),
        }
    }
}

impl std::error::Error for TsError {}

impl TsSource {
    /// Rate comes from the PCR span: bytes between the first and last PCR of one PID,
    /// divided by the time between them.
    pub fn from_pcr(data: impl Into<Bytes>) -> Result<Self, TsError> {
        let data = whole_packets(data.into())?;
        let bytes_per_sec = pcr_byte_rate(&data).ok_or(TsError::NoPcr)?;
        Ok(Self {
            data,
            bytes_per_sec,
        })
    }

    pub fn with_bitrate(data: impl Into<Bytes>, bits_per_sec: f64) -> Result<Self, TsError> {
        let data = whole_packets(data.into())?;
        Ok(Self {
            data,
            bytes_per_sec: bits_per_sec / 8.0,
        })
    }

    pub fn bytes_per_sec(&self) -> f64 {
        self.bytes_per_sec
    }

    /// Loops the file forever. Chunk n is released at start + n * chunk / rate.
    pub fn paced(&self) -> impl Stream<Item = Bytes> + Send + 'static {
        let data = self.data.clone();
        let chunk = (CHUNK_PACKETS * PACKET).min(data.len());
        let rate = self.bytes_per_sec;
        let start = Instant::now();
        futures_util::stream::unfold((0usize, 0u64), move |(offset, sent)| {
            let data = data.clone();
            async move {
                tokio::time::sleep_until(start + Duration::from_secs_f64(sent as f64 / rate)).await;
                let end = (offset + chunk).min(data.len());
                let piece = data.slice(offset..end);
                let next = if end == data.len() { 0 } else { end };
                Some((piece, (next, sent + (end - offset) as u64)))
            }
        })
    }
}

fn whole_packets(data: Bytes) -> Result<Bytes, TsError> {
    let len = data.len() / PACKET * PACKET;
    if len == 0 || data.as_chunks::<PACKET>().0.iter().any(|p| p[0] != SYNC) {
        return Err(TsError::NotTs);
    }
    Ok(data.slice(..len))
}

fn pcr_byte_rate(data: &[u8]) -> Option<f64> {
    let mut pcr_pid = None;
    let mut first: Option<(usize, u64)> = None;
    let mut last: Option<(usize, u64)> = None;
    for (i, p) in data.as_chunks::<PACKET>().0.iter().enumerate() {
        let Some((pid, pcr)) = packet_pcr(p) else {
            continue;
        };
        if *pcr_pid.get_or_insert(pid) != pid {
            continue;
        }
        if first.is_none() {
            first = Some((i * PACKET, pcr));
        }
        last = Some((i * PACKET, pcr));
    }
    let ((b0, t0), (b1, t1)) = (first?, last?);
    let ticks = (t1 + PCR_WRAP - t0) % PCR_WRAP;
    (ticks > 0 && b1 > b0).then(|| (b1 - b0) as f64 * PCR_HZ / ticks as f64)
}

fn packet_pcr(p: &[u8]) -> Option<(u16, u64)> {
    let pid = u16::from_be_bytes([p[1] & 0x1f, p[2]]);
    let has_adaptation = p[3] & 0x20 != 0;
    if !has_adaptation || p[4] < 7 || p[5] & 0x10 == 0 {
        return None;
    }
    let b = &p[6..12];
    let base = (u64::from(b[0]) << 25)
        | (u64::from(b[1]) << 17)
        | (u64::from(b[2]) << 9)
        | (u64::from(b[3]) << 1)
        | (u64::from(b[4]) >> 7);
    let ext = (u64::from(b[4] & 1) << 8) | u64::from(b[5]);
    Some((pid, base * 300 + ext))
}

/// A TS of `secs` seconds at `bits_per_sec`, one PID, a PCR every 32 packets.
/// For tests that need a stream without FFmpeg.
pub fn synthetic(bits_per_sec: f64, secs: f64) -> Vec<u8> {
    let packets = (bits_per_sec / 8.0 * secs / PACKET as f64) as usize;
    let mut out = Vec::with_capacity(packets * PACKET);
    for i in 0..packets {
        let mut p = [0xffu8; PACKET];
        p[0] = SYNC;
        p[1] = 0x01;
        p[2] = 0x00;
        if i % 32 == 0 {
            let pcr = (i * PACKET) as f64 * 8.0 / bits_per_sec * PCR_HZ;
            let (base, ext) = ((pcr as u64) / 300, (pcr as u64) % 300);
            p[3] = 0x30 | (i as u8 & 0x0f);
            p[4] = 7;
            p[5] = 0x10;
            p[6] = (base >> 25) as u8;
            p[7] = (base >> 17) as u8;
            p[8] = (base >> 9) as u8;
            p[9] = (base >> 1) as u8;
            p[10] = ((base & 1) << 7) as u8 | 0x7e | (ext >> 8) as u8;
            p[11] = ext as u8;
        } else {
            p[3] = 0x10 | (i as u8 & 0x0f);
        }
        out.extend_from_slice(&p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcr_rate_matches_the_rate_the_stream_was_built_at() {
        let src = TsSource::from_pcr(synthetic(15_000_000.0, 2.0)).unwrap();
        let mbps = src.bytes_per_sec() * 8.0 / 1e6;
        assert!((mbps - 15.0).abs() < 0.01, "{mbps}");
    }

    #[test]
    fn rejects_non_ts() {
        assert!(matches!(
            TsSource::from_pcr(vec![0u8; 188 * 4]),
            Err(TsError::NotTs)
        ));
    }
}
