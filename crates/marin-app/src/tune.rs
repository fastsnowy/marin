//! A tuned source: a receive thread fills a ring buffer, and a playhead plays from it. Files go
//! through the buffer too, so capture and timeshift read the same way for both.
//!
//! Timeshift replaces the playhead: a new player opens on the buffer at a keyframe, while the
//! receive thread keeps writing. The old player plays on until the new one has opened.

use std::io::Read;
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use marin_buffer::{AtEnd, RingBuffer, Writer};
use marin_media::{Mark, Player, Selection, Startup};
use marin_source::{Client, Service};

use crate::model::Playback;
use crate::video::{Picture, picture_of};

/// Where the stream comes from. Every tune of a Mirakurun service opens a new stream.
#[derive(Clone)]
pub enum Source {
    File(PathBuf),
    Mirakurun { client: Client, service: Service },
}

impl Source {
    /// Recorded in capture metadata.
    pub fn describe(&self) -> String {
        match self {
            Source::File(path) => path.display().to_string(),
            Source::Mirakurun { client, service } => format!("{}services/{}/stream", client.base(), service.id),
        }
    }
}

/// A player reading the buffer from some offset on.
pub struct Playhead {
    pub player: Player<Picture>,
    /// The buffer offset the player has read up to. Every frame on screen was read before it.
    pub read_position: Arc<AtomicU64>,
    pub mode: Playback,
}

impl Playhead {
    /// Opens a player on the buffer at `at`, which should be a keyframe. Blocks until the player
    /// has read the PMT, which the buffer prepends to a stream opened past offset 0.
    pub fn open(buffer: &RingBuffer, at: u64, mode: Playback, startup: Startup, selection: Selection) -> Result<Self, String> {
        let stream = buffer.stream(at, AtEnd::Follow).map_err(|e| format!("buffer: {e}"))?;
        let read_position = stream.position();
        let player = Player::open(stream, startup, selection, |frame| picture_of(&frame)).map_err(|e| format!("player: {e}"))?;
        Ok(Playhead { player, read_position, mode })
    }
}

pub struct Tuned {
    pub buffer: RingBuffer,
    pub head: Playhead,
    /// Whether the source has a live edge to return to. A file is pumped in as it is read.
    pub live: bool,
    /// The read position the file pump paces itself by: the current playhead's.
    pace: Arc<Mutex<Arc<AtomicU64>>>,
    _receiver: Receiver,
}

impl Tuned {
    /// Creates the buffer, starts receiving into it, and opens the player on it. Blocks until the
    /// player has read the stream's PMT.
    pub fn start(source: Source, buffer_bytes: u64, buffer_dir: PathBuf, selection: Selection) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let started = Instant::now();
        let startup = Startup::new(started);
        let name = format!("marin-{}-{}.buf", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let packets = NonZeroU64::new((buffer_bytes / 188).max(1024)).expect("nonzero");
        std::fs::create_dir_all(&buffer_dir).map_err(|e| format!("buffer dir: {e}"))?;
        let (writer, buffer) = marin_buffer::create(&buffer_dir.join(name), packets).map_err(|e| format!("buffer: {e}"))?;
        let stream = buffer.stream(0, AtEnd::Follow).map_err(|e| format!("buffer: {e}"))?;
        let read_position = stream.position();
        let pace = Arc::new(Mutex::new(read_position.clone()));
        let stop = Arc::new(AtomicBool::new(false));
        let receive_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let describe = source.describe();
        let live = matches!(source, Source::Mirakurun { .. });
        let thread = {
            let (stop, pace, startup, receive_error) = (stop.clone(), pace.clone(), startup.clone(), receive_error.clone());
            std::thread::Builder::new()
                .name("marin-receive".into())
                .spawn(move || {
                    let result = match &source {
                        Source::File(path) => pump_file(path, writer, &stop, &pace),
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
        let player = match Player::open(stream, startup, selection, |frame| picture_of(&frame)) {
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
        Ok(Tuned { buffer, head: Playhead { player, read_position, mode: Playback::Live }, live, pace, _receiver: receiver })
    }

    /// Swaps in a playhead opened on this buffer; the old player stops as it drops.
    pub fn replace_head(&mut self, head: Playhead) {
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

/// Copies the file into the buffer as the player reads it, at most half the buffer ahead, so the
/// half behind the player stays available for capture and rewinding.
fn pump_file(path: &std::path::Path, mut writer: Writer, stop: &AtomicBool, pace: &Mutex<Arc<AtomicU64>>) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let buffer = writer.buffer();
    let mut chunk = vec![0; 188 * 1024];
    while !stop.load(Ordering::Acquire) {
        let read = pace.lock().unwrap_or_else(PoisonError::into_inner).load(Ordering::Acquire);
        if buffer.retained().end.saturating_sub(read) > buffer.capacity() / 2 {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        match file.read(&mut chunk).map_err(|e| e.to_string())? {
            0 => return Ok(()),
            n => writer.append(&chunk[..n]).map_err(|e| e.to_string())?,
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
