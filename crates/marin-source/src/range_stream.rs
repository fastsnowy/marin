//! Synchronous random access to a remote file (a recorded MPEG-TS) over HTTP `Range` requests,
//! for code that probes and demuxes from blocking threads. Reads go through a small LRU cache of
//! fixed-size chunks, so probing the head and tail and then reading sequentially costs few round
//! trips.

use std::io;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, RANGE};
use tokio::runtime::Handle;

use crate::recorder::{RecorderError, status_error};

pub const CHUNK_SIZE: u64 = 512 * 1024;
pub const CACHE_CHUNKS: usize = 16;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub struct HttpRangeReader {
    client: reqwest::Client,
    rt: Handle,
    url: String,
    len: u64,
    cache: Mutex<ChunkCache>,
}

impl HttpRangeReader {
    /// Finds the file's length (`HEAD`, else `GET` of byte 0). Like every method here it blocks on
    /// `rt`, so it must be called from a plain thread, not from inside an async task.
    pub fn open(
        client: reqwest::Client,
        rt: tokio::runtime::Handle,
        url: String,
    ) -> Result<Self, RecorderError> {
        let len = rt.block_on(total_length(&client, &url))?;
        Ok(Self {
            client,
            rt,
            url,
            len,
            cache: Mutex::new(ChunkCache::default()),
        })
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Range requests sent so far; cache hits do not count.
    pub fn fetch_count(&self) -> u64 {
        self.lock().fetches
    }

    /// Fills `buf` from `offset`, short only at the end of the file. Returns 0 at or past the end.
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || offset >= self.len {
            return Ok(0);
        }
        let end = offset.saturating_add(buf.len() as u64).min(self.len);
        let mut pos = offset;
        while pos < end {
            let index = pos / CHUNK_SIZE;
            let chunk = self.chunk(index)?;
            let within = (pos - index * CHUNK_SIZE) as usize;
            if within >= chunk.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("{}: chunk {index} ended early", self.url),
                ));
            }
            let n = (chunk.len() - within).min((end - pos) as usize);
            let at = (pos - offset) as usize;
            buf[at..at + n].copy_from_slice(&chunk[within..within + n]);
            pos += n as u64;
        }
        Ok((pos - offset) as usize)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ChunkCache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The cache lock is not held across the request, so other threads keep reading cached chunks.
    fn chunk(&self, index: u64) -> io::Result<Bytes> {
        if let Some(data) = self.lock().get(index) {
            return Ok(data);
        }
        let start = index * CHUNK_SIZE;
        let last = (start + CHUNK_SIZE).min(self.len) - 1;
        let data = self
            .rt
            .block_on(fetch_range(&self.client, &self.url, start, last))
            .map_err(io::Error::other)?;
        let mut cache = self.lock();
        cache.fetches += 1;
        if data.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{}: empty response for bytes {start}-{last}", self.url),
            ));
        }
        cache.insert(index, data.clone());
        Ok(data)
    }
}

impl std::fmt::Debug for HttpRangeReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpRangeReader")
            .field("url", &self.url)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct ChunkCache {
    chunks: Vec<CachedChunk>,
    clock: u64,
    fetches: u64,
}

struct CachedChunk {
    index: u64,
    data: Bytes,
    last_used: u64,
}

impl ChunkCache {
    fn get(&mut self, index: u64) -> Option<Bytes> {
        self.clock += 1;
        let clock = self.clock;
        let chunk = self.chunks.iter_mut().find(|c| c.index == index)?;
        chunk.last_used = clock;
        Some(chunk.data.clone())
    }

    fn insert(&mut self, index: u64, data: Bytes) {
        self.clock += 1;
        if let Some(existing) = self.chunks.iter_mut().find(|c| c.index == index) {
            existing.data = data;
            existing.last_used = self.clock;
            return;
        }
        if self.chunks.len() >= CACHE_CHUNKS
            && let Some(oldest) = (0..self.chunks.len()).min_by_key(|&i| self.chunks[i].last_used)
        {
            self.chunks.swap_remove(oldest);
        }
        self.chunks.push(CachedChunk {
            index,
            data,
            last_used: self.clock,
        });
    }
}

async fn total_length(client: &reqwest::Client, url: &str) -> Result<u64, RecorderError> {
    let connect = |e: reqwest::Error| RecorderError::Connect(e.to_string());
    let head = client
        .head(url)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(connect)?;
    if head.status().is_success()
        && let Some(len) = head
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&len| len > 0)
    {
        return Ok(len);
    }
    // HEAD unsupported (FastAPI answers 405) or without a length: ask for the first byte.
    let response = client
        .get(url)
        .header(RANGE, "bytes=0-0")
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(connect)?;
    let status = response.status();
    if status != StatusCode::PARTIAL_CONTENT {
        return Err(if status.is_success() {
            RecorderError::Unsupported(format!("{url} does not support Range requests"))
        } else {
            let body = response.bytes().await.unwrap_or_default();
            status_error(status.as_u16(), url, &body)
        });
    }
    response
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit_once('/'))
        .and_then(|(_, total)| total.trim().parse::<u64>().ok())
        .ok_or_else(|| RecorderError::Decode(format!("{url}: no total length in Content-Range")))
}

/// Bytes `start..=last`. Anything but `206 Partial Content` is an error: a `200` means the server
/// ignored the range and would send the whole recording.
async fn fetch_range(
    client: &reqwest::Client,
    url: &str,
    start: u64,
    last: u64,
) -> Result<Bytes, RecorderError> {
    let response = client
        .get(url)
        .header(RANGE, format!("bytes={start}-{last}"))
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|e| RecorderError::Connect(e.to_string()))?;
    let status = response.status();
    if status != StatusCode::PARTIAL_CONTENT {
        return Err(if status.is_success() {
            RecorderError::Unsupported(format!("{url} ignored the Range request"))
        } else {
            let body = response.bytes().await.unwrap_or_default();
            status_error(status.as_u16(), url, &body)
        });
    }
    response
        .bytes()
        .await
        .map_err(|e| RecorderError::Connect(format!("{url}: {e}")))
}
