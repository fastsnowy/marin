//! A tuned source: a receive thread fills a ring buffer, and a playhead plays from it. Recordings
//! (local files and recorder streams read with HTTP ranges) go through the buffer too, so capture
//! and timeshift read the same way for every source.
//!
//! Timeshift replaces the playhead: a new player opens on the buffer at a keyframe, while the
//! receive thread keeps writing. The old player plays on until the new one has opened.

use std::num::NonZeroU64;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use marin_buffer::{AtEnd, RingBuffer, Writer};
use marin_media::{Mark, Player, Selection, Startup, VideoFrame};
use marin_source::{Client, HttpRangeReader, Service};
use marin_ts::seek::TsSource;

use crate::model::Playback;

/// A recorder's TS file read with HTTP `Range` requests, as a [`TsSource`].
pub struct HttpRangeTsSource(pub Arc<HttpRangeReader>);

impl TsSource for HttpRangeTsSource {
    fn len(&self) -> u64 {
        self.0.len()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read_at(offset, buf)
    }
}

/// Where the stream comes from. Every tune of a Mirakurun service opens a new stream.
#[derive(Clone)]
pub enum Source {
    Mirakurun { client: Client, service: Service },
    /// A whole recording read from `start_offset` on. Past offset 0 the buffer starts with
    /// `start_psi` (the PAT and PMT in effect there), and `start_ms` is the time of the first
    /// frame in the recording.
    Seekable { source: Arc<dyn TsSource>, describe: String, start_offset: u64, start_psi: Vec<u8>, start_ms: u64 },
}

impl Source {
    /// Recorded in capture metadata.
    pub fn describe(&self) -> String {
        match self {
            Source::Mirakurun { client, service } => format!("{}services/{}/stream", client.base(), service.id),
            Source::Seekable { describe, .. } => describe.clone(),
        }
    }
}

/// A player reading the buffer from some offset on, presenting each frame as an `F`.
pub struct Playhead<F> {
    pub player: Player<F>,
    /// The buffer offset the player has read up to. Every frame on screen was read before it.
    pub read_position: Arc<AtomicU64>,
    pub mode: Playback,
}

impl<F: Send + 'static> Playhead<F> {
    /// Opens a player on the buffer at `at`, which should be a keyframe. Blocks until the player
    /// has read the PMT, which the buffer prepends to a stream opened past offset 0.
    pub fn open(
        buffer: &RingBuffer,
        at: u64,
        mode: Playback,
        startup: Startup,
        selection: Selection,
        present: impl FnMut(VideoFrame) -> F + Send + 'static,
    ) -> Result<Self, String> {
        let stream = buffer.stream(at, AtEnd::Follow).map_err(|e| format!("buffer: {e}"))?;
        let read_position = stream.position();
        let player = Player::open(stream, startup, selection, present).map_err(|e| format!("player: {e}"))?;
        Ok(Playhead { player, read_position, mode })
    }
}

pub struct Tuned<F> {
    pub buffer: RingBuffer,
    pub head: Playhead<F>,
    /// Whether the source has a live edge to return to. A recording is pumped in as it is read.
    pub live: bool,
    /// The recording time of the buffer's first frame, in ms: 0 for a live stream or a recording
    /// opened at its start, the seek target's time for one opened past it.
    pub base_elapsed_ms: u64,
    /// The read position the file pump paces itself by: the current playhead's.
    pace: Arc<Mutex<Arc<AtomicU64>>>,
    _receiver: Receiver,
}

impl<F: Send + 'static> Tuned<F> {
    /// Creates the buffer, starts receiving into it, and opens the player on it. Blocks until the
    /// player has read the stream's PMT.
    pub fn start(
        source: Source,
        buffer_bytes: u64,
        buffer_dir: PathBuf,
        selection: Selection,
        present: impl FnMut(VideoFrame) -> F + Send + 'static,
    ) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let started = Instant::now();
        let startup = Startup::new(started);
        let name = format!("marin-{}-{}.buf", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let packets = NonZeroU64::new((buffer_bytes / 188).max(1024)).expect("nonzero");
        std::fs::create_dir_all(&buffer_dir).map_err(|e| format!("buffer dir: {e}"))?;
        let buf_path = buffer_dir.join(name);
        let (writer, buffer) = match &source {
            Source::Seekable { start_psi, .. } if !start_psi.is_empty() => marin_buffer::create_with_psi(&buf_path, packets, start_psi),
            _ => marin_buffer::create(&buf_path, packets),
        }
        .map_err(|e| format!("buffer: {e}"))?;
        let stream = buffer.stream(0, AtEnd::Follow).map_err(|e| format!("buffer: {e}"))?;
        let read_position = stream.position();
        let pace = Arc::new(Mutex::new(read_position.clone()));
        let stop = Arc::new(AtomicBool::new(false));
        let receive_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let describe = source.describe();
        let live = matches!(source, Source::Mirakurun { .. });
        let base_elapsed_ms = match &source {
            Source::Seekable { start_ms, .. } => *start_ms,
            Source::Mirakurun { .. } => 0,
        };
        let thread = {
            let (stop, pace, startup, receive_error) = (stop.clone(), pace.clone(), startup.clone(), receive_error.clone());
            std::thread::Builder::new()
                .name("marin-receive".into())
                .spawn(move || {
                    let result = match &source {
                        Source::Seekable { source, start_offset, .. } => pump_seekable(&**source, *start_offset, writer, &stop, &pace),
                        Source::Mirakurun { client, service } => receive_stream(client, service, writer, &stop, &startup),
                    };
                    if let Err(e) = result {
                        eprintln!("marin: receive {}: {e}", source.describe());
                        *receive_error.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
                    }
                })
                .map_err(|e| e.to_string())?
        };
        // If the player fails to open, dropping the receiver stops and joins the thread before we
        // read `receive_error`, avoiding a race between `writer` drop waking the player and the
        // thread storing its error.
        let receiver = Receiver { stop, thread: Some(thread) };
        let player = match Player::open(stream, startup, selection, present) {
            Ok(player) => player,
            Err(e) => {
                drop(receiver);
                if let Some(recv_err) = receive_error.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                    return Err(format!("受信エラー: {recv_err}"));
                }
                return Err(format!("player: {e}"));
            }
        };
        println!("tune: {describe} opened in {} ms", started.elapsed().as_millis());
        Ok(Tuned { buffer, head: Playhead { player, read_position, mode: Playback::Live }, live, base_elapsed_ms, pace, _receiver: receiver })
    }

    /// Swaps in a playhead opened on this buffer; the old player stops as it drops.
    pub fn replace_head(&mut self, head: Playhead<F>) {
        *self.pace.lock().unwrap_or_else(PoisonError::into_inner) = head.read_position.clone();
        self.head = head;
    }
}

/// The receive thread. Dropping it stops and joins the thread, which drops the writer and so
/// ends the player's input.
struct Receiver {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Copies the recording from `start` into the buffer as the player reads it, at most half the
/// buffer ahead, so the half behind the player stays available for capture and rewinding.
fn pump_seekable(source: &dyn TsSource, start: u64, mut writer: Writer, stop: &AtomicBool, pace: &Mutex<Arc<AtomicU64>>) -> Result<(), String> {
    let buffer = writer.buffer();
    let mut chunk = vec![0; 188 * 1024];
    let mut pos = start;
    while !stop.load(Ordering::Acquire) {
        let read = pace.lock().unwrap_or_else(PoisonError::into_inner).load(Ordering::Acquire);
        if buffer.retained().end.saturating_sub(read) > buffer.capacity() / 2 {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        match source.read_at(pos, &mut chunk).map_err(|e| e.to_string())? {
            0 => return Ok(()),
            n => {
                writer.append(&chunk[..n]).map_err(|e| e.to_string())?;
                pos += n as u64;
            }
        }
    }
    Ok(())
}

/// Backoff delays before retrying an initial Mirakurun stream request that failed before any
/// bytes were received (e.g. a tuner briefly busy or warming up on first launch).
const INITIAL_RETRY_BACKOFFS: [Duration; 2] = [Duration::from_millis(300), Duration::from_millis(800)];

/// Appends the service's stream until `stop` is set or the server ends it.
fn receive_stream(client: &Client, service: &Service, mut writer: Writer, stop: &AtomicBool, startup: &Startup) -> Result<(), String> {
    crate::tokio_runtime().block_on(async {
        let mut received_any = false;
        let mut attempt = 0usize;
        loop {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            let err = match client.stream(service.id, 0).await {
                Ok(mut stream) => {
                    startup.mark(Mark::ResponseHeaders);
                    let mut stream_err = None;
                    while !stop.load(Ordering::Acquire) {
                        // Wake now and then to see `stop` even if the server goes quiet.
                        match tokio::time::timeout(Duration::from_millis(200), stream.next()).await {
                            Err(_) => {}
                            Ok(None) => {
                                stream_err = Some("the server ended the stream".to_owned());
                                break;
                            }
                            Ok(Some(chunk)) => match chunk {
                                Ok(chunk) => {
                                    if !chunk.is_empty() {
                                        received_any = true;
                                        startup.mark_with(Mark::FirstBytes, format_args!("len={}", chunk.len()));
                                    }
                                    writer.append(&chunk).map_err(|e| e.to_string())?;
                                }
                                Err(e) => {
                                    stream_err = Some(e.to_string());
                                    break;
                                }
                            },
                        }
                    }
                    match stream_err {
                        None => return Ok(()),
                        Some(e) => e,
                    }
                }
                Err(e) => e.to_string(),
            };

            if received_any || stop.load(Ordering::Acquire) || attempt >= INITIAL_RETRY_BACKOFFS.len() {
                return Err(err);
            }
            let wait = INITIAL_RETRY_BACKOFFS[attempt];
            attempt += 1;
            eprintln!("marin: receive {} attempt {attempt} failed before first bytes ({err}); retrying in {} ms", service.id, wait.as_millis());
            let slept_until = Instant::now() + wait;
            while Instant::now() < slept_until && !stop.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    })
}
