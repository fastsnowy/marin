//! A tuned source: a receive thread fills a ring buffer, and a playhead plays from it. Recordings
//! (local files and recorder streams read with HTTP ranges) go through the buffer too, so capture
//! and timeshift read the same way for every source.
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
use futures_util::future::{Either, select};
use marin_buffer::{AtEnd, RingBuffer, Writer};
use marin_media::{Mark, Player, Selection, Startup, VideoFrame};
use marin_source::{Backend, HttpRangeReader, Service};
use marin_ts::seek::TsSource;

use crate::model::Playback;
use crate::service_filter::ServiceFilter;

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

/// Where the stream comes from. Every tune of a live service opens a new stream.
#[derive(Clone)]
pub enum Source {
    Live { backend: Box<Backend>, service: Service },
    /// A whole recording read from `start_offset` on. Past offset 0 the buffer starts with
    /// `start_psi` (the PAT and PMT in effect there), and `start_ms` is the time of the first
    /// frame in the recording. `max_ahead` caps the bytes read ahead of the player.
    Seekable { source: Arc<dyn TsSource>, describe: String, max_ahead: Option<u64>, start_offset: u64, start_psi: Vec<u8>, start_ms: u64 },
}

impl Source {
    /// Recorded in capture metadata.
    pub fn describe(&self) -> String {
        match self {
            Source::Live { backend, service } => backend.stream_name(service.id),
            Source::Seekable { describe, .. } => describe.clone(),
        }
    }
}

/// Wraps a `Read` stream so `Player::open` returns EOF promptly if `cancel` is set before opening
/// finishes. Once `opened` is set, `cancel` is ignored so dropping a superseded-job handle after
/// handoff never interrupts normal playback.
struct OpenCancelRead<R> {
    inner: R,
    cancel: Arc<AtomicBool>,
    opened: Arc<AtomicBool>,
}

impl<R: Read> Read for OpenCancelRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.opened.load(Ordering::Acquire) && self.cancel.load(Ordering::Acquire) {
            return Ok(0);
        }
        self.inner.read(buf)
    }
}

fn should_stop(stop: &AtomicBool, cancel: &AtomicBool, opened: &AtomicBool) -> bool {
    stop.load(Ordering::Acquire) || (!opened.load(Ordering::Acquire) && cancel.load(Ordering::Acquire))
}

async fn run_until_stop<F: Future>(stop: &AtomicBool, cancel: &AtomicBool, opened: &AtomicBool, fut: F) -> Option<F::Output> {
    if should_stop(stop, cancel, opened) {
        return None;
    }
    let check = std::pin::pin!(async {
        while !should_stop(stop, cancel, opened) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let fut = std::pin::pin!(fut);
    match select(check, fut).await {
        Either::Left(((), _)) => None,
        Either::Right((val, _)) => Some(val),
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
        Self::open_cancellable(buffer, at, mode, startup, selection, present, Arc::new(AtomicBool::new(false)))
    }

    /// Like [`Self::open`], aborting early if `cancel` is set before opening completes.
    pub fn open_cancellable(
        buffer: &RingBuffer,
        at: u64,
        mode: Playback,
        startup: Startup,
        selection: Selection,
        present: impl FnMut(VideoFrame) -> F + Send + 'static,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        if cancel.load(Ordering::Acquire) {
            return Err("cancelled".into());
        }
        let stream = buffer.stream(at, AtEnd::Follow).map_err(|e| format!("buffer: {e}"))?;
        let read_position = stream.position();
        let opened = Arc::new(AtomicBool::new(false));
        let reader = OpenCancelRead { inner: stream, cancel: cancel.clone(), opened: opened.clone() };
        let player = Player::open(reader, startup, selection, present).map_err(|e| {
            if cancel.load(Ordering::Acquire) {
                "cancelled".to_owned()
            } else {
                format!("player: {e}")
            }
        })?;
        opened.store(true, Ordering::Release);
        if cancel.load(Ordering::Acquire) {
            drop(player);
            return Err("cancelled".into());
        }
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
    receive_error: Arc<Mutex<Option<String>>>,
    /// The viewer was told of `receive_error` while the buffer still had something to play.
    pub(crate) receive_error_notified: bool,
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
        Self::start_cancellable(source, buffer_bytes, buffer_dir, selection, present, Arc::new(AtomicBool::new(false)))
    }

    /// Like [`Self::start`], stopping the receive thread and aborting `Player::open` early if
    /// `cancel` is set before opening completes.
    pub fn start_cancellable(
        source: Source,
        buffer_bytes: u64,
        buffer_dir: PathBuf,
        selection: Selection,
        present: impl FnMut(VideoFrame) -> F + Send + 'static,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if cancel.load(Ordering::Acquire) {
            return Err("cancelled".into());
        }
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
        let opened = Arc::new(AtomicBool::new(false));
        let receive_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let describe = source.describe();
        let live = matches!(source, Source::Live { .. });
        let base_elapsed_ms = match &source {
            Source::Seekable { start_ms, .. } => *start_ms,
            Source::Live { .. } => 0,
        };
        let thread = {
            let (stop, cancel, opened, pace, startup, receive_error) = (
                stop.clone(),
                cancel.clone(),
                opened.clone(),
                pace.clone(),
                startup.clone(),
                receive_error.clone(),
            );
            std::thread::Builder::new()
                .name("marin-receive".into())
                .spawn(move || {
                    let result = match &source {
                        Source::Seekable { source, max_ahead, start_offset, .. } => pump_seekable(&**source, *start_offset, *max_ahead, writer, &stop, &cancel, &opened, &pace),
                        Source::Live { backend, service } => receive_stream(backend, service, writer, &stop, &cancel, &opened, &startup),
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
        let reader = OpenCancelRead { inner: stream, cancel: cancel.clone(), opened: opened.clone() };
        let player = match Player::open(reader, startup, selection, present) {
            Ok(player) => player,
            Err(e) => {
                drop(receiver);
                if cancel.load(Ordering::Acquire) {
                    return Err("cancelled".into());
                }
                if let Some(recv_err) = receive_error.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                    return Err(format!("受信エラー: {recv_err}"));
                }
                return Err(format!("player: {e}"));
            }
        };
        opened.store(true, Ordering::Release);
        if cancel.load(Ordering::Acquire) {
            drop(player);
            drop(receiver);
            return Err("cancelled".into());
        }
        println!("tune: {describe} opened in {} ms", started.elapsed().as_millis());
        Ok(Tuned {
            buffer,
            head: Playhead { player, read_position, mode: Playback::Live },
            live,
            base_elapsed_ms,
            pace,
            receive_error,
            receive_error_notified: false,
            _receiver: receiver,
        })
    }

    /// Swaps in a playhead opened on this buffer; the old player stops as it drops.
    pub fn replace_head(&mut self, head: Playhead<F>) {
        *self.pace.lock().unwrap_or_else(PoisonError::into_inner) = head.read_position.clone();
        self.head = head;
    }
}

impl<F> Tuned<F> {
    /// The receive or buffer write error that ended the receive thread, if any.
    pub fn receive_error(&self) -> Option<String> {
        self.receive_error.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Whether the buffer holds bytes the player has not read yet.
    pub fn has_unread(&self) -> bool {
        self.head.read_position.load(Ordering::Acquire) < self.buffer.retained().end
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

/// Copies the recording from `start` into the buffer as the player reads it, at most `max_ahead`
/// and half the buffer ahead, so the half behind the player stays available for capture and
/// rewinding.
#[allow(clippy::too_many_arguments)]
fn pump_seekable(
    source: &dyn TsSource,
    start: u64,
    max_ahead: Option<u64>,
    mut writer: Writer,
    stop: &AtomicBool,
    cancel: &AtomicBool,
    opened: &AtomicBool,
    pace: &Mutex<Arc<AtomicU64>>,
) -> Result<(), String> {
    let buffer = writer.buffer();
    let half = buffer.capacity() / 2;
    let ahead = max_ahead.map_or(half, |max| max.min(half));
    let mut chunk = vec![0; 188 * 1024];
    let mut pos = start;
    while !should_stop(stop, cancel, opened) {
        let read = pace.lock().unwrap_or_else(PoisonError::into_inner).load(Ordering::Acquire);
        if buffer.retained().end.saturating_sub(read) > ahead {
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

/// Backoff delays before retrying an initial stream request that failed before any
/// bytes were received (e.g. a tuner briefly busy or warming up on first launch).
const INITIAL_RETRY_BACKOFFS: [Duration; 2] = [Duration::from_millis(300), Duration::from_millis(800)];

/// Backoff delays before reopening a stream that dropped after it had delivered something.
const RECONNECT_BACKOFFS: [Duration; 3] = [Duration::from_millis(300), Duration::from_millis(800), Duration::from_millis(2000)];

/// A connection that delivered this much worked, so the next drop starts over with the retries.
const SUSTAINED_BYTES: usize = 188 * 1024;

/// How long an open EDCB stream may go without the PAT of the service tuned.
const SERVICE_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });

/// Appends the service's stream until `stop` (or pre-open `cancel`) is set, reopening it when it
/// drops. Fails once the retries run out.
fn receive_stream(
    backend: &Backend,
    service: &Service,
    mut writer: Writer,
    stop: &AtomicBool,
    cancel: &AtomicBool,
    opened: &AtomicBool,
    startup: &Startup,
) -> Result<(), String> {
    crate::tokio_runtime().block_on(async {
        let mut received_any = false;
        let mut attempt = 0usize;
        loop {
            if should_stop(stop, cancel, opened) {
                return Ok(());
            }
            let Some(stream_res) = run_until_stop(stop, cancel, opened, backend.stream(service.id)).await else {
                return Ok(());
            };
            let err = match stream_res {
                Ok(mut stream) => {
                    startup.mark(Mark::ResponseHeaders);
                    let mut stream_err = None;
                    let mut delivered = 0;
                    let mut filter = matches!(backend, Backend::Edcb(_)).then(|| ServiceFilter::new(service.service_id.0));
                    let opened_at = Instant::now();
                    while !should_stop(stop, cancel, opened) {
                        if filter.as_ref().is_some_and(|f| !f.started()) && opened_at.elapsed() >= SERVICE_TIMEOUT {
                            return Err(format!("{} の放送を受信できません。EDCB のチューナーの受信状況を確認してください", service.name));
                        }
                        // Wake now and then to see `stop`/`cancel` even if the server goes quiet.
                        match tokio::time::timeout(Duration::from_millis(50), stream.next()).await {
                            Err(_) => {}
                            Ok(None) => {
                                stream_err = Some("the server ended the stream".to_owned());
                                break;
                            }
                            Ok(Some(chunk)) => match chunk {
                                Ok(chunk) => {
                                    let filtered = filter.as_mut().map(|f| f.push(&chunk));
                                    let chunk = filtered.as_deref().unwrap_or(&chunk);
                                    if !chunk.is_empty() {
                                        received_any = true;
                                        startup.mark_with(Mark::FirstBytes, format_args!("len={}", chunk.len()));
                                    }
                                    writer.append(chunk).map_err(|e| e.to_string())?;
                                    delivered += chunk.len();
                                    if delivered >= SUSTAINED_BYTES {
                                        attempt = 0;
                                    }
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
                // The EDCB client has retried for as long as a tuner takes to start.
                Err(e) if matches!(backend, Backend::Edcb(_)) && !received_any => return Err(e.to_string()),
                Err(e) => e.to_string(),
            };

            if should_stop(stop, cancel, opened) {
                return Ok(());
            }
            let backoffs: &[Duration] = if received_any { &RECONNECT_BACKOFFS } else { &INITIAL_RETRY_BACKOFFS };
            let Some(&wait) = backoffs.get(attempt) else { return Err(err) };
            attempt += 1;
            eprintln!("marin: receive {} failed ({err}); retry {attempt} in {} ms", service.id, wait.as_millis());
            let slept_until = Instant::now() + wait;
            while Instant::now() < slept_until && !should_stop(stop, cancel, opened) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::mpsc;

    use marin_source::{NetworkId, ServerUrl, ServiceId, ServiceItemId};

    use super::*;
    use crate::service_filter::tests::{data_packet, pat_packets};
    use crate::test_edcb;

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("marin-tune-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn start_cancellable_aborts_promptly_when_cancelled_during_stalled_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let (closed_tx, closed_rx) = mpsc::channel();

        let server = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let mut req = Vec::new();
            let mut chunk = [0u8; 512];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => req.extend_from_slice(&chunk[..n]),
                }
            }
            let _ = accepted_tx.send(());
            // Hold the response open without headers until the client drops the connection.
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let mut drain = [0u8; 32];
            let _ = stream.read(&mut drain);
            let _ = closed_tx.send(());
        });

        let scratch = ScratchDir::new("cancel");
        let backend = Backend::new(ServerUrl::parse(&format!("http://{addr}")).unwrap(), || 1);
        let service = Service {
            id: ServiceItemId(1),
            service_id: ServiceId(1),
            network_id: NetworkId(1),
            name: "Test".into(),
            service_type: 1,
            logo_id: None,
            has_logo_data: false,
            remote_control_key_id: None,
            channel: None,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let bg_cancel = cancel.clone();
        let dir = scratch.0.clone();

        let tune = std::thread::spawn(move || {
            Tuned::start_cancellable(Source::Live { backend: Box::new(backend), service }, 1 << 20, dir, Selection::default(), |_| (), bg_cancel)
        });

        accepted_rx.recv_timeout(Duration::from_secs(5)).expect("client should connect to stream endpoint");
        let cancelled_at = Instant::now();
        cancel.store(true, Ordering::Release);

        let result = tune.join().unwrap();
        assert!(result.is_err(), "cancelled tune must not succeed");
        assert!(cancelled_at.elapsed() < Duration::from_secs(1), "cancelled tune took too long: {:?}", cancelled_at.elapsed());
        assert!(closed_rx.recv_timeout(Duration::from_secs(1)).is_ok(), "stalled stream socket should close on cancel");
        let _ = server.join();
    }

    /// An endless recording that counts what was read of it.
    struct CountedSource(AtomicU64);

    impl TsSource for CountedSource {
        fn len(&self) -> u64 {
            u64::MAX
        }

        fn read_at(&self, _: u64, buf: &mut [u8]) -> std::io::Result<usize> {
            buf.fill(0);
            self.0.fetch_add(buf.len() as u64, Ordering::Relaxed);
            Ok(buf.len())
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_pump_reads_ahead_of_the_player_only_as_far_as_allowed() {
        const CHUNK: u64 = 188 * 1024;
        let scratch = ScratchDir::new("ahead");
        for (max_ahead, ahead) in [(Some(1 << 20), 1 << 20), (None, 188 * 20_000), (Some(1 << 30), 188 * 20_000)] {
            let (writer, _buffer) = marin_buffer::create(&scratch.0.join("ring.buf"), NonZeroU64::new(40_000).unwrap()).unwrap();
            let source = CountedSource(AtomicU64::new(0));
            let read = Arc::new(AtomicU64::new(0));
            let (stop, idle) = (AtomicBool::new(false), AtomicBool::new(false));
            std::thread::scope(|s| {
                let pace = Mutex::new(read.clone());
                let (source, stop, idle) = (&source, &stop, &idle);
                s.spawn(move || pump_seekable(source, 0, max_ahead, writer, stop, idle, idle, &pace));
                for position in [0, 3 << 20] {
                    read.store(position, Ordering::Release);
                    wait_until("the pump to fill its allowance", || source.0.load(Ordering::Relaxed) > position + ahead);
                    std::thread::sleep(Duration::from_millis(50));
                    let got = source.0.load(Ordering::Relaxed);
                    assert!(got <= position + ahead + CHUNK, "{max_ahead:?}: {got} bytes read at {position}");
                }
                stop.store(true, Ordering::Release);
            });
        }
    }

    fn service() -> Service {
        Service {
            id: ServiceItemId(1),
            service_id: ServiceId(1),
            network_id: NetworkId(1),
            name: "Test".into(),
            service_type: 1,
            logo_id: None,
            has_logo_data: false,
            remote_control_key_id: None,
            channel: None,
        }
    }

    /// Runs `receive_stream` against a server that answers its connections with `bodies` in turn,
    /// closing each, and refuses any more. Returns the result, the connections made and the bytes
    /// received.
    fn receive(name: &str, bodies: Vec<Vec<u8>>) -> (Result<(), String>, usize, Vec<u8>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut served = 0;
            for body in bodies {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 512];
                while !request.ends_with(b"\r\n\r\n") {
                    let n = socket.read(&mut chunk).unwrap();
                    request.extend_from_slice(&chunk[..n]);
                }
                socket.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").unwrap();
                socket.write_all(&body).unwrap();
                served += 1;
            }
            served
        });
        let scratch = ScratchDir::new(name);
        let (writer, buffer) = marin_buffer::create(&scratch.0.join("ring.buf"), NonZeroU64::new(20_000).unwrap()).unwrap();
        let backend = Backend::new(ServerUrl::parse(&format!("http://{addr}")).unwrap(), || 1);
        let idle = AtomicBool::new(false);
        let result = receive_stream(&backend, &service(), writer, &idle, &idle, &idle, &Startup::new(Instant::now()));
        let mut received = Vec::new();
        buffer.stream(0, AtEnd::Stop).unwrap().read_to_end(&mut received).unwrap();
        (result, server.join().unwrap(), received)
    }

    #[test]
    fn a_stream_that_keeps_dropping_after_working_is_reopened_every_time() {
        let bodies: Vec<Vec<u8>> = (1..=5).map(|n| vec![n; SUSTAINED_BYTES]).collect();
        let (result, connections, received) = receive("reopen", bodies.clone());
        assert!(result.is_err(), "the server is gone for good");
        assert_eq!(connections, 5);
        assert!(received == bodies.concat(), "every connection's bytes are appended in order");
    }

    #[test]
    fn a_stream_that_drops_at_once_every_time_fails_after_the_retries() {
        let (result, connections, received) = receive("exhausted", vec![vec![1; 188]; 1 + RECONNECT_BACKOFFS.len()]);
        assert_eq!(result.unwrap_err(), "the server ended the stream");
        assert_eq!(connections, 1 + RECONNECT_BACKOFFS.len());
        assert_eq!(received.len(), 188 * connections);
    }

    /// Runs `receive_stream` for service 1024 of an EDCB that relays `ts`, until the first `want`
    /// bytes arrived or it failed.
    fn receive_edcb(name: &str, ts: Vec<u8>, want: u64) -> (Result<(), String>, Vec<u8>) {
        let backend = test_edcb::serve(move |command| match command {
            test_edcb::FILE_COPY => Some(test_edcb::channels(&[1024])),
            test_edcb::NWTV_ID_SET_CH => Some(7i32.to_le_bytes().to_vec()),
            test_edcb::RELAY_VIEW_STREAM => Some(ts.clone()),
            _ => None,
        });
        let (network, service_id) = (NetworkId(32736), ServiceId(1024));
        let service = Service { id: ServiceItemId::new(network, service_id), service_id, network_id: network, ..service() };
        let scratch = ScratchDir::new(name);
        let (writer, buffer) = marin_buffer::create(&scratch.0.join("ring.buf"), NonZeroU64::new(2_000).unwrap()).unwrap();
        let (stop, idle) = (AtomicBool::new(false), AtomicBool::new(false));
        let result = std::thread::scope(|s| {
            let receiving = s.spawn(|| receive_stream(&backend, &service, writer, &stop, &idle, &idle, &Startup::new(Instant::now())));
            wait_until("the stream", || receiving.is_finished() || buffer.retained().end >= want);
            stop.store(true, Ordering::Release);
            receiving.join().unwrap()
        });
        let mut received = Vec::new();
        buffer.stream(0, AtEnd::Stop).unwrap().read_to_end(&mut received).unwrap();
        (result, received)
    }

    #[test]
    fn an_edcb_stream_is_buffered_from_the_service_tuned() {
        let stale = [pat_packets(&[(101, 0x100)]), data_packet(0x111, 1)].concat();
        let wanted = [pat_packets(&[(1024, 0x1F0)]), data_packet(0x111, 2), data_packet(0x112, 3)].concat();
        let (result, received) = receive_edcb("edcb", [stale, wanted.clone()].concat(), wanted.len() as u64);
        assert_eq!(result, Ok(()));
        assert!(received == wanted);
    }

    #[test]
    fn an_edcb_tuner_that_does_not_start_is_reported_without_more_tries() {
        let tries = Arc::new(AtomicU64::new(0));
        let counted = tries.clone();
        let backend = test_edcb::serve(move |command| match command {
            test_edcb::FILE_COPY => Some(test_edcb::channels(&[1024])),
            test_edcb::NWTV_ID_SET_CH => {
                counted.fetch_add(1, Ordering::SeqCst);
                None
            }
            _ => None,
        });
        let service = Service { id: ServiceItemId::new(NetworkId(32736), ServiceId(1024)), ..service() };
        let scratch = ScratchDir::new("edcb-refused");
        let result = Tuned::start(Source::Live { backend: Box::new(backend), service }, 1 << 20, scratch.0.clone(), Selection::default(), |_| ());
        assert!(result.is_err_and(|e| e.contains("受信エラー")));
        assert_eq!(tries.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_edcb_stream_without_the_service_is_an_error() {
        let other = [pat_packets(&[(101, 0x100)]), data_packet(0x111, 1), data_packet(0x111, 2)].concat();
        let (result, received) = receive_edcb("edcb-other", other, 1);
        assert!(result.unwrap_err().contains("Test"), "the error names the service");
        assert!(received.is_empty());
    }
}
