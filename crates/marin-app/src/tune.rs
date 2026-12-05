//! A tuned source: a receive thread fills a ring buffer, and the player follows the buffer.
//! Files go through the buffer too, so capture reads the same way for both.

use std::io::Read;
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use marin_buffer::{AtEnd, RingBuffer, Writer};
use marin_media::{Mark, Player, Startup};
use marin_source::{Client, Service};

use crate::video::{Picture, picture_of};

/// About 1 GiB: eight minutes of terrestrial HD. The file is sparse until written.
const BUFFER_PACKETS: u64 = (1 << 30) / 188;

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

pub struct Tuned {
    pub buffer: RingBuffer,
    pub player: Player<Picture>,
    /// The buffer offset the player has read up to. Every frame on screen was read before it.
    pub read_position: Arc<AtomicU64>,
    _receiver: Receiver,
}

impl Tuned {
    /// Creates the buffer, starts receiving into it, and opens the player on it. Blocks while the
    /// player probes the stream, about a second of live data.
    pub fn start(source: Source) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let started = Instant::now();
        let startup = Startup::new(started);
        let name = format!("marin-{}-{}.buf", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let packets = NonZeroU64::new(BUFFER_PACKETS).expect("nonzero");
        let (writer, buffer) = marin_buffer::create(&std::env::temp_dir().join(name), packets).map_err(|e| format!("buffer: {e}"))?;
        let stream = buffer.stream(0, AtEnd::Follow).map_err(|e| format!("buffer: {e}"))?;
        let read_position = stream.position();
        let stop = Arc::new(AtomicBool::new(false));
        let describe = source.describe();
        let thread = {
            let (stop, read_position, startup) = (stop.clone(), read_position.clone(), startup.clone());
            std::thread::Builder::new()
                .name("marin-receive".into())
                .spawn(move || {
                    let result = match &source {
                        Source::File(path) => pump_file(path, writer, &stop, &read_position),
                        Source::Mirakurun { client, service } => receive_stream(client, service, writer, &stop, &startup),
                    };
                    if let Err(e) = result {
                        eprintln!("marin: receive {}: {e}", source.describe());
                    }
                })
                .map_err(|e| e.to_string())?
        };
        // If the player fails to open, dropping the receiver stops the thread.
        let receiver = Receiver { stop, thread: Some(thread) };
        let player = Player::open(stream, startup, |frame| picture_of(&frame)).map_err(|e| format!("player: {e}"))?;
        println!("tune: {describe} opened in {} ms", started.elapsed().as_millis());
        Ok(Tuned { buffer, player, read_position, _receiver: receiver })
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
/// half behind the player stays available for capture.
fn pump_file(path: &std::path::Path, mut writer: Writer, stop: &AtomicBool, read_position: &AtomicU64) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let buffer = writer.buffer();
    let mut chunk = vec![0; 188 * 1024];
    while !stop.load(Ordering::Acquire) {
        if buffer.retained().end.saturating_sub(read_position.load(Ordering::Acquire)) > buffer.capacity() / 2 {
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

/// Appends the service's stream until `stop` is set or the server ends it.
fn receive_stream(client: &Client, service: &Service, mut writer: Writer, stop: &AtomicBool, startup: &Startup) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let mut stream = client.stream(service.id, 0).await.map_err(|e| e.to_string())?;
        startup.mark(Mark::ResponseHeaders);
        while !stop.load(Ordering::Acquire) {
            // Wake now and then to see `stop` even if the server goes quiet.
            match tokio::time::timeout(Duration::from_millis(200), stream.next()).await {
                Err(_) => {}
                Ok(None) => return Err("the server ended the stream".into()),
                Ok(Some(chunk)) => {
                    let chunk = chunk.map_err(|e| e.to_string())?;
                    if !chunk.is_empty() {
                        startup.mark_with(Mark::FirstBytes, format_args!("len={}", chunk.len()));
                    }
                    writer.append(&chunk).map_err(|e| e.to_string())?
                }
            }
        }
        Ok(())
    })
}
