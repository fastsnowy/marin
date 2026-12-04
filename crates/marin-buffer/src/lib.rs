//! Disk ring buffer for the received TS, used for timeshift and capture look-back.
//!
//! Every appended byte gets a logical offset that never resets: the n-th byte ever appended has
//! offset n and lives at file position n % capacity. Offsets are the same ones [`TsParser`]
//! reports for the same bytes, so an entry in the buffer's [`StreamIndex`] can be opened with
//! [`RingBuffer::reader`] directly.
//!
//! # Concurrency
//!
//! There is one [`Writer`]: [`create`] returns the only one, it is not `Clone`, and
//! [`Writer::append`] takes `&mut self`. [`RingBuffer`] handles and [`Reader`]s are `Send` and
//! can live on any thread. They share the file through positional reads and writes (`pread` /
//! `pwrite`), so no file cursor is shared, and two atomics:
//!
//! - `end`, one past the last byte written. The writer raises it after the bytes are in the file.
//! - `oldest`, the first byte that is still intact. The writer raises it before it overwrites
//!   anything.
//!
//! A reader reads only below `end`, then loads `oldest` again after the read. If `oldest` has
//! passed the read position, the bytes may be torn and the read fails with
//! [`ReadError::Overwritten`] instead of returning them. The same check makes it safe for the
//! writer to lap a slow reader. The index sits behind a mutex. Only the writer changes it, and
//! handles get read access through [`RingBuffer::with_index`].

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::num::NonZeroU64;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError};

use marin_ts::{PACKET_LEN, StreamIndex, TsEvent, TsParser};

/// Creates the buffer file at `path`, sized to `capacity_packets` TS packets.
///
/// The file is a scratch file: on Unix its name is removed at once and on Windows it is opened
/// delete-on-close, so it disappears when the last handle drops, crashes included.
pub fn create(path: &Path, capacity_packets: NonZeroU64) -> io::Result<(Writer, RingBuffer)> {
    let capacity = capacity_packets.get() * PACKET_LEN as u64;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        options.custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    std::fs::remove_file(path)?;
    file.set_len(capacity)?;
    let shared = Arc::new(Shared {
        file,
        capacity,
        oldest: AtomicU64::new(0),
        end: AtomicU64::new(0),
        index: Mutex::new(StreamIndex::new()),
    });
    let writer = Writer {
        shared: shared.clone(),
        parser: TsParser::new(),
        events: Vec::new(),
    };
    Ok((writer, RingBuffer { shared }))
}

struct Shared {
    file: File,
    capacity: u64,
    oldest: AtomicU64,
    end: AtomicU64,
    index: Mutex<StreamIndex>,
}

impl Shared {
    fn ensure_intact(&self, position: u64) -> Result<(), ReadError> {
        let oldest = self.oldest.load(SeqCst);
        if position < oldest {
            return Err(ReadError::Overwritten { position, oldest });
        }
        Ok(())
    }

    fn check_open(&self, position: u64) -> Result<(), ReadError> {
        let end = self.end.load(SeqCst);
        if position > end {
            return Err(ReadError::NotWritten { position, end });
        }
        self.ensure_intact(position)
    }

    /// Splits `[logical, logical + len)` at the end of the file. `len` is at most `capacity`.
    fn physical(&self, logical: u64, len: usize) -> (u64, usize) {
        let at = logical % self.capacity;
        (at, len.min((self.capacity - at) as usize))
    }

    fn write_at(&self, logical: u64, data: &[u8]) -> io::Result<()> {
        let (at, first) = self.physical(logical, data.len());
        pwrite(&self.file, &data[..first], at)?;
        pwrite(&self.file, &data[first..], 0)
    }

    fn read_at(&self, logical: u64, buf: &mut [u8]) -> io::Result<()> {
        let (at, first) = self.physical(logical, buf.len());
        let (head, tail) = buf.split_at_mut(first);
        pread(&self.file, head, at)?;
        pread(&self.file, tail, 0)
    }
}

/// The receive side. Appends bytes, parses them, and keeps the index in step with what the file
/// still holds.
pub struct Writer {
    shared: Arc<Shared>,
    parser: TsParser,
    events: Vec<TsEvent>,
}

impl Writer {
    /// Appends a chunk of the stream as received; chunks need not be packet-aligned.
    pub fn append(&mut self, data: &[u8]) -> io::Result<()> {
        let s = &*self.shared;
        let end = s.end.load(SeqCst);
        let new_end = end + data.len() as u64;
        let new_oldest = new_end.saturating_sub(s.capacity);
        s.oldest
            .store(new_oldest.max(s.oldest.load(SeqCst)), SeqCst);
        let kept = &data[data.len() - data.len().min(s.capacity as usize)..];
        s.write_at(new_end - kept.len() as u64, kept)?;
        s.end.store(new_end, SeqCst);

        self.parser.feed(data, &mut self.events);
        let mut index = s.index.lock().unwrap_or_else(PoisonError::into_inner);
        for event in self.events.drain(..) {
            index.push(&event);
        }
        index.drop_before(new_oldest);
        Ok(())
    }

    pub fn buffer(&self) -> RingBuffer {
        RingBuffer {
            shared: self.shared.clone(),
        }
    }
}

/// A shared handle for opening readers and querying the index.
#[derive(Clone)]
pub struct RingBuffer {
    shared: Arc<Shared>,
}

impl RingBuffer {
    /// Size of the file in bytes.
    pub fn capacity(&self) -> u64 {
        self.shared.capacity
    }

    /// Logical offsets that can be read right now.
    pub fn retained(&self) -> Range<u64> {
        let end = self.shared.end.load(SeqCst);
        self.shared.oldest.load(SeqCst).min(end)..end
    }

    /// Opens a reader at logical offset `at`, which may equal the end to follow live data.
    pub fn reader(&self, at: u64) -> Result<Reader, ReadError> {
        self.shared.check_open(at)?;
        Ok(Reader {
            shared: self.shared.clone(),
            position: at,
        })
    }

    pub fn with_index<R>(&self, f: impl FnOnce(&StreamIndex) -> R) -> R {
        f(&self
            .shared
            .index
            .lock()
            .unwrap_or_else(PoisonError::into_inner))
    }
}

/// Reads forward from a logical offset.
pub struct Reader {
    shared: Arc<Shared>,
    position: u64,
}

impl Reader {
    pub fn position(&self) -> u64 {
        self.position
    }

    pub fn seek(&mut self, at: u64) -> Result<(), ReadError> {
        self.shared.check_open(at)?;
        self.position = at;
        Ok(())
    }

    /// Reads up to `buf.len()` bytes. `Ok(0)` means the reader has caught up with the writer.
    /// On error the position is unchanged.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, ReadError> {
        let s = &*self.shared;
        let end = s.end.load(SeqCst);
        s.ensure_intact(self.position)?;
        let n = buf.len().min((end - self.position) as usize);
        if n == 0 {
            return Ok(0);
        }
        s.read_at(self.position, &mut buf[..n])?;
        s.ensure_intact(self.position)?;
        self.position += n as u64;
        Ok(n)
    }
}

#[derive(Debug)]
pub enum ReadError {
    /// The bytes at `position` were overwritten; `oldest` is the first offset still held.
    Overwritten {
        position: u64,
        oldest: u64,
    },
    /// `position` is past `end`, the last byte written so far.
    NotWritten {
        position: u64,
        end: u64,
    },
    Io(io::Error),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overwritten { position, oldest } => {
                write!(
                    f,
                    "offset {position} was overwritten; the buffer now starts at {oldest}"
                )
            }
            Self::NotWritten { position, end } => write!(
                f,
                "offset {position} is past the end of the buffer at {end}"
            ),
            Self::Io(e) => write!(f, "buffer file: {e}"),
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ReadError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[cfg(unix)]
fn pread(file: &File, buf: &mut [u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, at)
}

#[cfg(unix)]
fn pwrite(file: &File, buf: &[u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, buf, at)
}

#[cfg(windows)]
fn pread(file: &File, mut buf: &mut [u8], mut at: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_read(buf, at)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf = &mut buf[n..];
        at += n as u64;
    }
    Ok(())
}

#[cfg(windows)]
fn pwrite(file: &File, mut buf: &[u8], mut at: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_write(buf, at)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        buf = &buf[n..];
        at += n as u64;
    }
    Ok(())
}
