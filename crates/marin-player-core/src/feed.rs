//! Keeps the programme guide fresh on a background thread. A Mirakurun sends every programme at
//! once, then change events. An EDCB is asked service by service, again every few minutes; it
//! handles one request at a time, so tuning may wait for one service's programmes.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::task::{Context, Poll, Waker};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::future::{Either, select};
use marin_guide::Guide;
use marin_source::edcb::EdcbClient;
use marin_source::{Backend, Client, Event, Program, Service};

/// How long to wait before reconnecting after the server drops the event stream or fails.
const RETRY: Duration = Duration::from_secs(5);

/// How often the guide of an EDCB, which sends no change events, is loaded again.
const RELOAD: Duration = Duration::from_secs(5 * 60);

pub enum Feed {
    /// A whole new guide: the first load, every reload after a reconnect, and an EDCB's guide
    /// whenever it changed.
    Loaded(Guide),
    /// A change after the last load, in the order the server sent it.
    Event(Event),
    /// The load or the event stream failed; the thread retries.
    Failed(String),
}

struct CancelState {
    cancelled: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

#[derive(Clone)]
struct Cancel(Arc<CancelState>);

impl Cancel {
    fn new() -> Self {
        Self(Arc::new(CancelState {
            cancelled: AtomicBool::new(false),
            waker: Mutex::new(None),
        }))
    }

    fn cancel(&self) {
        let waker = {
            let mut slot = self.0.waker.lock().unwrap_or_else(PoisonError::into_inner);
            self.0.cancelled.store(true, Ordering::Release);
            slot.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    fn cancelled(&self) -> Cancelled<'_> {
        Cancelled(&self.0)
    }
}

struct Cancelled<'a>(&'a CancelState);

impl Future for Cancelled<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0.cancelled.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        let mut slot = self.0.waker.lock().unwrap_or_else(PoisonError::into_inner);
        // Re-check under the lock so a concurrent `cancel()` cannot miss the registered waker.
        if self.0.cancelled.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        *slot = Some(cx.waker().clone());
        Poll::Pending
    }
}

async fn run_or_cancel<F: Future>(cancel: &Cancel, fut: F) -> Option<F::Output> {
    if cancel.is_cancelled() {
        return None;
    }
    let cancelled = std::pin::pin!(cancel.cancelled());
    let fut = std::pin::pin!(fut);
    match select(cancelled, fut).await {
        Either::Left(((), _)) => None,
        Either::Right((out, _)) => Some(out),
    }
}

/// Receiver for [`Feed`] updates. Dropping it wakes and stops the background guide thread
/// immediately so an idle `/api/events/stream` connection or a sleep is never leaked.
pub struct FeedHandle {
    rx: mpsc::Receiver<Feed>,
    cancel: Cancel,
}

impl FeedHandle {
    pub fn try_iter(&self) -> mpsc::TryIter<'_, Feed> {
        self.rx.try_iter()
    }
}

impl Drop for FeedHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Starts the thread. Dropping the returned [`FeedHandle`] stops it promptly.
pub fn spawn(backend: Backend, launched: Instant) -> FeedHandle {
    spawn_inner(backend, launched, RETRY, RELOAD).0
}

fn spawn_inner(backend: Backend, launched: Instant, retry: Duration, reload: Duration) -> (FeedHandle, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let cancel = Cancel::new();
    let bg_cancel = cancel.clone();
    let thread = std::thread::Builder::new()
        .name("marin-guide".into())
        .spawn(move || {
            crate::tokio_runtime().block_on(async {
                while !bg_cancel.is_cancelled() {
                    let gone = match &backend {
                        Backend::Mirakurun(client) => follow(client, &tx, launched, &bg_cancel).await,
                        Backend::Edcb(client) => reload_every(reload, client, &tx, launched, &bg_cancel).await,
                    };
                    let error = match gone {
                        Ok(Gone::Receiver) => return,
                        Ok(Gone::Server) => "the server closed the event stream".to_owned(),
                        Err(e) => e.to_string(),
                    };
                    if bg_cancel.is_cancelled() {
                        return;
                    }
                    eprintln!("marin: guide: {error}");
                    if tx.send(Feed::Failed(error)).is_err() {
                        return;
                    }
                    if run_or_cancel(&bg_cancel, tokio::time::sleep(retry)).await.is_none() {
                        return;
                    }
                }
            });
        })
        .expect("spawn guide thread");
    (FeedHandle { rx, cancel }, thread)
}

fn build(services: Vec<Service>, programs: Vec<Program>, started: Instant, launched: Instant) -> Guide {
    let fetched = started.elapsed();
    let count = programs.len();
    let built = Instant::now();
    let guide = Guide::new(services, programs);
    println!(
        "guide: loaded {count} programs for {} services: fetch+parse {} ms, build {:.1} ms, at {} ms after launch",
        guide.services().len(),
        fetched.as_millis(),
        built.elapsed().as_secs_f64() * 1e3,
        launched.elapsed().as_millis()
    );
    guide
}

enum Gone {
    Receiver,
    Server,
}

/// Loads the guide, then forwards events until one side goes away. The event stream opens
/// before the programmes are fetched, so no change between the two is lost; events that repeat
/// what the load already holds are harmless, since applying them is idempotent.
async fn follow(client: &Client, tx: &mpsc::Sender<Feed>, launched: Instant, cancel: &Cancel) -> Result<Gone, marin_source::Error> {
    let Some(events) = run_or_cancel(cancel, client.events()).await else {
        return Ok(Gone::Receiver);
    };
    let mut events = events?;
    let started = Instant::now();
    let Some(services) = run_or_cancel(cancel, client.services()).await else {
        return Ok(Gone::Receiver);
    };
    let services = services?;
    let Some(programs) = run_or_cancel(cancel, client.programs()).await else {
        return Ok(Gone::Receiver);
    };
    let guide = build(services, programs?, started, launched);
    if tx.send(Feed::Loaded(guide)).is_err() {
        return Ok(Gone::Receiver);
    }
    while let Some(next) = run_or_cancel(cancel, events.next()).await {
        let Some(event) = next else {
            return Ok(Gone::Server);
        };
        if tx.send(Feed::Event(event?)).is_err() {
            return Ok(Gone::Receiver);
        }
    }
    Ok(Gone::Receiver)
}

/// Loads the guide every `every`, forwarding it when it is not the one last sent, until the
/// receiver goes away or a load fails.
async fn reload_every(every: Duration, client: &EdcbClient, tx: &mpsc::Sender<Feed>, launched: Instant, cancel: &Cancel) -> Result<Gone, marin_source::Error> {
    let mut sent = None;
    loop {
        let started = Instant::now();
        let Some(services) = run_or_cancel(cancel, client.services()).await else {
            return Ok(Gone::Receiver);
        };
        let services = services?;
        let Some(programs) = run_or_cancel(cancel, client.programs()).await else {
            return Ok(Gone::Receiver);
        };
        let loaded = Some((services, programs?));
        if loaded != sent {
            let (services, programs) = loaded.clone().expect("just loaded");
            if tx.send(Feed::Loaded(build(services, programs, started, launched))).is_err() {
                return Ok(Gone::Receiver);
            }
            sent = loaded;
        }
        if run_or_cancel(cancel, tokio::time::sleep(every)).await.is_none() {
            return Ok(Gone::Receiver);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;

    use marin_source::ServerUrl;

    use super::*;
    use crate::test_edcb;

    fn read_request_line(stream: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        String::from_utf8_lossy(&buf).lines().next().unwrap_or_default().to_owned()
    }

    #[test]
    fn dropping_feed_handle_cancels_open_event_stream_promptly() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (closed_tx, closed_rx) = mpsc::channel();

        let server = std::thread::spawn(move || {
            let mut handlers = Vec::new();
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let closed_tx = closed_tx.clone();
                handlers.push(std::thread::spawn(move || {
                    let line = read_request_line(&mut stream);
                    if line.contains("/api/events/stream") {
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n[\n");
                        let _ = stream.flush();
                        // Hold the event stream open until the client drops the connection.
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                        let mut drain = [0u8; 32];
                        let _ = stream.read(&mut drain);
                        let _ = closed_tx.send(());
                    } else {
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]");
                        let _ = stream.flush();
                    }
                }));
            }
            for h in handlers {
                let _ = h.join();
            }
        });

        let backend = Backend::new(ServerUrl::parse(&format!("http://{addr}")).unwrap(), || 1);
        let (handle, thread) = spawn_inner(backend, Instant::now(), Duration::from_secs(30), RELOAD);

        let msg = handle.rx.recv_timeout(Duration::from_secs(5)).expect("guide should load");
        assert!(matches!(msg, Feed::Loaded(_)));

        let dropped_at = Instant::now();
        drop(handle);
        thread.join().unwrap();
        assert!(dropped_at.elapsed() < Duration::from_secs(1), "guide thread took too long to exit: {:?}", dropped_at.elapsed());
        assert!(closed_rx.recv_timeout(Duration::from_secs(1)).is_ok(), "SSE socket should close on drop");
        let _ = server.join();
    }

    #[test]
    fn dropping_feed_handle_cancels_retry_sleep_promptly() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = read_request_line(&mut stream);
                let _ = stream.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = stream.flush();
            }
        });

        let backend = Backend::new(ServerUrl::parse(&format!("http://{addr}")).unwrap(), || 1);
        let (handle, thread) = spawn_inner(backend, Instant::now(), Duration::from_secs(30), RELOAD);

        let msg = handle.rx.recv_timeout(Duration::from_secs(5)).expect("expected failure before retry sleep");
        assert!(matches!(msg, Feed::Failed(_)));

        let dropped_at = Instant::now();
        drop(handle);
        thread.join().unwrap();
        assert!(dropped_at.elapsed() < Duration::from_secs(1), "retry sleep was not cancelled: {:?}", dropped_at.elapsed());
        let _ = server.join();
    }

    #[test]
    fn an_edcb_guide_is_sent_again_only_when_it_changed() {
        let listed = Arc::new(Mutex::new(vec![1024]));
        let loads = Arc::new(AtomicUsize::new(0));
        let (served, counted) = (listed.clone(), loads.clone());
        let backend = test_edcb::serve(move |command| match command {
            test_edcb::FILE_COPY => Some(test_edcb::channels(&served.lock().unwrap())),
            test_edcb::ENUM_PG_INFO_EX => {
                counted.fetch_add(1, Ordering::SeqCst);
                Some(test_edcb::EMPTY_VECTOR.to_vec())
            }
            _ => None,
        });
        let (handle, thread) = spawn_inner(backend, Instant::now(), Duration::from_secs(30), Duration::from_millis(10));
        let loaded = || match handle.rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Feed::Loaded(guide)) => guide.services().iter().map(|s| s.service_id.0).collect::<Vec<_>>(),
            Ok(Feed::Failed(e)) => panic!("{e}"),
            Ok(Feed::Event(_)) | Err(_) => panic!("expected a guide"),
        };
        assert_eq!(loaded(), [1024]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while loads.load(Ordering::SeqCst) < 5 {
            assert!(Instant::now() < deadline, "the guide was not loaded again");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(handle.rx.try_recv().is_err(), "the same guide is not sent twice");
        *listed.lock().unwrap() = vec![1024, 1025];
        assert_eq!(loaded(), [1024, 1025]);
        drop(handle);
        thread.join().unwrap();
    }
}
