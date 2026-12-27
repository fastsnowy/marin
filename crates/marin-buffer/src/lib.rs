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
//! - `end`, one past the last byte written. The writer raises it after the bytes are in the file
//!   and the index covers them.
//! - `oldest`, the first byte that is still intact. The writer raises it before it overwrites
//!   anything.
//!
//! A reader reads only below `end`, then loads `oldest` again after the read. If `oldest` has
//! passed the read position, the bytes may be torn and the read fails with
//! [`ReadError::Overwritten`] instead of returning them. The same check makes it safe for the
//! writer to lap a slow reader. The index sits behind a mutex. Only the writer changes it, and
//! handles get read access through [`RingBuffer::with_index`].
//!
//! A [`TsStream`] wraps a reader as an [`io::Read`] for a demuxer. It can follow the writer,
//! waiting on a condvar the writer signals after each append, and ends once the [`Writer`] is
//! dropped.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::num::NonZeroU64;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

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
        closed: AtomicBool::new(false),
        appended: (Mutex::new(()), Condvar::new()),
        index: Mutex::new(StreamIndex::new()),
        psi: Mutex::new(Arc::from([])),
    });
    let writer = Writer {
        shared: shared.clone(),
        parser: TsParser::new(),
        events: Vec::new(),
    };
    Ok((writer, RingBuffer { shared }))
}

/// [`create`], then [`Writer::seed_psi`]: a buffer for a recording opened at a seek point, which
/// starts with the PAT and PMT in effect there.
pub fn create_with_psi(
    path: &Path,
    capacity_packets: NonZeroU64,
    psi_packets: &[u8],
) -> io::Result<(Writer, RingBuffer)> {
    let (mut writer, buffer) = create(path, capacity_packets)?;
    writer.seed_psi(psi_packets)?;
    Ok((writer, buffer))
}

struct Shared {
    file: File,
    capacity: u64,
    oldest: AtomicU64,
    end: AtomicU64,
    /// Set when the writer is dropped: nothing more will be appended.
    closed: AtomicBool,
    /// Signalled after each append and on close, for followers waiting at the end.
    appended: (Mutex<()>, Condvar),
    index: Mutex<StreamIndex>,
    /// The latest PAT and PMT as TS packets ([`TsParser::psi_packets`]).
    psi: Mutex<Arc<[u8]>>,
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

    fn signal(&self) {
        let _guard = self
            .appended
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.appended.1.notify_all();
    }

    /// Blocks until `end` passes `position`, the writer closes, or `timeout` runs out.
    fn wait_past(&self, position: u64, timeout: Duration) {
        let guard = self
            .appended
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.end.load(SeqCst) > position || self.closed.load(SeqCst) {
            return;
        }
        let _ = self.appended.1.wait_timeout(guard, timeout);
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
        {
            let mut index = s.index.lock().unwrap_or_else(PoisonError::into_inner);
            index.drop_before(new_oldest);
            s.oldest
                .store(new_oldest.max(s.oldest.load(SeqCst)), SeqCst);
        }
        let kept = &data[data.len() - data.len().min(s.capacity as usize)..];
        s.write_at(new_end - kept.len() as u64, kept)?;

        self.parser.feed(data, &mut self.events);
        if self
            .events
            .iter()
            .any(|e| matches!(e, TsEvent::Pat(_) | TsEvent::Pmt(_)))
        {
            *s.psi.lock().unwrap_or_else(PoisonError::into_inner) =
                self.parser.psi_packets().into();
        }
        // `end` rises under the index lock, so an indexed frame can always be opened and a reader
        // that sees the new `end` finds its frames in the index.
        let mut index = s.index.lock().unwrap_or_else(PoisonError::into_inner);
        for event in self.events.drain(..) {
            index.push(&event);
        }
        // A chunk longer than the buffer overwrites its own start.
        index.drop_before(new_oldest);
        s.end.store(new_end, SeqCst);
        drop(index);
        s.signal();
        Ok(())
    }

    /// Puts `psi_packets` (whole TS packets, as `marin_ts::seek::SeekTarget::psi_packets`) at
    /// offset 0 of an empty buffer, before the stream is appended from a seek point in a
    /// recording. The parser then knows the PIDs from the first appended packet, so a keyframe
    /// there is indexed, and [`RingBuffer::stream`] at 0 opens with the tables.
    ///
    /// It is an [`append`](Self::append) that checks its input: plain `append` of the same bytes
    /// works too. Packets misaligned with the bytes that follow would cost the parser its sync
    /// and the keyframe, so `psi_packets` must be a whole number of packets, each with its sync
    /// byte, and the buffer must be empty. Empty `psi_packets` does nothing.
    ///
    /// Index offsets are buffer offsets: the byte at source offset `o` sits at
    /// `o - byte_offset + psi_packets.len()`. `elapsed` starts at 0 on the first indexed frame,
    /// so add the seek target's `actual_ms` for the time in the recording.
    pub fn seed_psi(&mut self, psi_packets: &[u8]) -> io::Result<()> {
        let invalid = |why| Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        if self.shared.end.load(SeqCst) != 0 {
            return invalid("PSI can only seed an empty buffer");
        }
        if !psi_packets.len().is_multiple_of(PACKET_LEN)
            || psi_packets
                .chunks(PACKET_LEN)
                .any(|p| p[0] != marin_ts::SYNC_BYTE)
        {
            return invalid("PSI must be whole TS packets");
        }
        self.append(psi_packets)
    }

    pub fn buffer(&self) -> RingBuffer {
        RingBuffer {
            shared: self.shared.clone(),
        }
    }
}

/// Closes the buffer: following streams end once they have read everything.
impl Drop for Writer {
    fn drop(&mut self) {
        self.shared.closed.store(true, SeqCst);
        self.shared.signal();
    }
}

/// A shared handle for opening readers and querying the index.
#[derive(Clone)]
pub struct RingBuffer {
    shared: Arc<Shared>,
}

impl RingBuffer {
    /// Reports whether `self` and `other` share the same underlying buffer allocation.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }

    /// Reports whether the writer has closed, so no more data will arrive.
    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(SeqCst)
    }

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

    /// An [`io::Read`] of the stream from logical offset `at`. See [`TsStream`].
    pub fn stream(&self, at: u64, at_end: AtEnd) -> Result<TsStream, ReadError> {
        let reader = self.reader(at)?;
        let prefix = if at == 0 {
            Arc::from([])
        } else {
            self.shared
                .psi
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        };
        Ok(TsStream {
            position: Arc::new(AtomicU64::new(at)),
            reader,
            prefix,
            prefix_read: 0,
            at_end,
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

/// What a [`TsStream`] does once it has read everything written so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtEnd {
    /// End the stream: read what the buffer holds now.
    Stop,
    /// Wait for the writer, and end only after the [`Writer`] is dropped: follow a live stream.
    Follow,
}

/// How long a following read waits before it returns [`io::ErrorKind::Interrupted`], so a caller
/// such as FFmpeg's custom I/O can check its own cancel flag and retry.
const FOLLOW_WAIT: Duration = Duration::from_millis(50);

/// The stream from a logical offset, as an [`io::Read`] for a demuxer.
///
/// A stream that opens past offset 0 starts with the latest PAT and PMT ([`TsParser::psi_packets`]),
/// so a demuxer can use the packets at the opening offset instead of dropping them until the
/// tables repeat. Opened at a keyframe, the keyframe is the first picture it decodes.
///
/// With [`AtEnd::Follow`], a reader the writer laps jumps forward to the oldest keyframe the
/// buffer still holds, as a timeshift that fell off the end of the buffer would.
pub struct TsStream {
    reader: Reader,
    prefix: Arc<[u8]>,
    prefix_read: usize,
    at_end: AtEnd,
    position: Arc<AtomicU64>,
}

impl TsStream {
    /// The logical offset of the next byte to read from the buffer, kept current while another
    /// thread owns the stream. Prefix bytes do not count.
    pub fn position(&self) -> Arc<AtomicU64> {
        self.position.clone()
    }

    /// The oldest keyframe at or after `oldest`, else `oldest` itself.
    fn resume_point(&self, oldest: u64) -> u64 {
        let index = self.reader.shared.index.lock();
        let index = index.unwrap_or_else(PoisonError::into_inner);
        index
            .frames()
            .find(|f| f.keyframe && f.offset >= oldest)
            .map_or(oldest, |f| f.offset)
    }
}

impl io::Read for TsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.prefix_read < self.prefix.len() {
            let n = buf.len().min(self.prefix.len() - self.prefix_read);
            buf[..n].copy_from_slice(&self.prefix[self.prefix_read..][..n]);
            self.prefix_read += n;
            return Ok(n);
        }
        let n = match self.reader.read(buf) {
            Ok(n) => n,
            Err(ReadError::Overwritten { oldest, .. }) if self.at_end == AtEnd::Follow => {
                let resume = self.resume_point(oldest);
                self.reader
                    .seek(resume)
                    .map_err(|e| io::Error::other(e.to_string()))?;
                self.position.store(resume, SeqCst);
                return Err(io::ErrorKind::Interrupted.into());
            }
            Err(ReadError::Io(e)) => return Err(e),
            Err(e) => return Err(io::Error::other(e.to_string())),
        };
        let position = self.reader.position;
        self.position.store(position, SeqCst);
        if n > 0 || self.at_end == AtEnd::Stop {
            return Ok(n);
        }
        let shared = &self.reader.shared;
        if !shared.closed.load(SeqCst) {
            shared.wait_past(position, FOLLOW_WAIT);
            return Err(io::ErrorKind::Interrupted.into());
        }
        // The writer raised `end` for its last append before it closed, so one more read gets
        // anything that landed between that read and the close.
        if shared.end.load(SeqCst) > position {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(0)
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
