//! The keyframe preview shown while the timeshift bar is dragged: a worker decodes the keyframe
//! nearest the pointer and shows it unless the drag ended first. A decode under way finishes even
//! when the pointer has moved on, so a steady drag keeps showing pictures; the worker then takes
//! the newest request and drops the ones in between.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use marin_buffer::RingBuffer;
use marin_ts::Pid;
use marin_ts::seek::{TsProbe, TsSource};

/// What a scrub preview decodes from: a keyframe of a ring buffer (the request key is its
/// offset), or a recording at `target_ms`, at the keyframe its source seeks to. The picture is of
/// the video on `video_pid`, or the main one for `None`.
pub enum ScrubSource {
    Buffer { buffer: RingBuffer, video_pid: Option<Pid> },
    Recording { source: Arc<dyn TsSource>, probe: TsProbe, target_ms: u64, video_pid: Option<Pid> },
}

/// A reader of a recording from a keyframe: its PSI packets first, then the source's bytes, until
/// `stop` is set or `max_bytes` have been read.
pub struct RecordingReader {
    source: Arc<dyn TsSource>,
    pos: u64,
    remaining: u64,
    prefix: std::io::Cursor<Vec<u8>>,
    stop: Arc<AtomicBool>,
    had_error: bool,
}

impl RecordingReader {
    pub fn new(source: Arc<dyn TsSource>, byte_offset: u64, prefix: Vec<u8>, max_bytes: u64, stop: Arc<AtomicBool>) -> Self {
        RecordingReader { source, pos: byte_offset, remaining: max_bytes, prefix: std::io::Cursor::new(prefix), stop, had_error: false }
    }

    pub fn had_error(&self) -> bool {
        self.had_error
    }
}

impl std::io::Read for RecordingReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.load(Ordering::Acquire) || self.remaining == 0 {
            return Ok(0);
        }
        let n = self.prefix.read(buf)?;
        if n > 0 {
            return Ok(n);
        }
        let len = buf.len().min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
        loop {
            match self.source.read_at(self.pos, &mut buf[..len]) {
                Ok(n) => {
                    self.pos += n as u64;
                    self.remaining -= n as u64;
                    return Ok(n);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted && !self.stop.load(Ordering::Acquire) => {}
                Err(e) => {
                    self.had_error = true;
                    return Err(e);
                }
            }
        }
    }
}

struct Req<B> {
    drag: u64,
    source: B,
    offset: u64,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    /// Bumped when a drag ends: what was asked for before does not show.
    drag: u64,
    offset: Option<u64>,
    cancel: Arc<AtomicBool>,
}

pub struct Scrub<B> {
    state: Arc<Mutex<State>>,
    jobs: Sender<Req<B>>,
}

impl<B: Send + 'static> Scrub<B> {
    /// Starts the worker: `decode` makes the picture at a keyframe offset (or gives up when its
    /// flag is set), and `show` puts it on screen.
    pub fn spawn<F>(decode: impl Fn(&B, u64, Arc<AtomicBool>) -> Option<F> + Send + 'static, show: impl Fn(F) + Send + 'static) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let (jobs, rx) = mpsc::channel::<Req<B>>();
        let worker = state.clone();
        std::thread::Builder::new()
            .name("marin-capture-scrub".into())
            .spawn(move || {
                while let Ok(mut req) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        req = newer;
                    }
                    if worker.lock().unwrap().drag != req.drag {
                        continue;
                    }
                    let Some(picture) = decode(&req.source, req.offset, req.cancel.clone()) else { continue };
                    let state = worker.lock().unwrap();
                    if state.drag == req.drag {
                        show(picture);
                    }
                    drop(state);
                }
            })
            .expect("spawn capture scrub thread");
        Scrub { state, jobs }
    }

    /// Asks for the keyframe at `offset` of `source`, unless it is the one asked for last.
    pub fn request(&self, source: B, offset: u64) {
        let mut state = self.state.lock().unwrap();
        if state.offset == Some(offset) {
            return;
        }
        state.offset = Some(offset);
        let _ = self.jobs.send(Req { drag: state.drag, source, offset, cancel: state.cancel.clone() });
    }

    /// Ends the drag: nothing asked for so far shows, and a decode under way stops.
    pub fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        state.cancel.store(true, Ordering::Release);
        state.cancel = Arc::new(AtomicBool::new(false));
        state.drag += 1;
        state.offset = None;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    use super::*;

    struct Fake {
        scrub: Scrub<()>,
        started: Receiver<u64>,
        go: Sender<()>,
        shown: Receiver<u64>,
    }

    /// A scrub whose decode reports it started, then waits for `go` before answering with the
    /// offset.
    fn fake() -> Fake {
        let (go, gate) = mpsc::channel::<()>();
        let (started_tx, started) = mpsc::channel();
        let (shown_tx, shown) = mpsc::channel();
        let gate = Mutex::new(gate);
        let scrub = Scrub::spawn(
            move |_: &(), offset, _| {
                let _ = started_tx.send(offset);
                gate.lock().unwrap().recv().ok()?;
                Some(offset)
            },
            move |offset| {
                let _ = shown_tx.send(offset);
            },
        );
        Fake { scrub, started, go, shown }
    }

    const WAIT: Duration = Duration::from_secs(2);
    const QUIET: Duration = Duration::from_millis(100);

    #[test]
    fn the_keyframe_under_the_pointer_shows_once() {
        let f = fake();
        f.scrub.request((), 100);
        f.scrub.request((), 100);
        assert_eq!(f.started.recv_timeout(WAIT), Ok(100));
        f.go.send(()).unwrap();
        assert_eq!(f.shown.recv_timeout(WAIT), Ok(100));
        assert!(f.started.recv_timeout(QUIET).is_err());
    }

    #[test]
    fn a_decode_under_way_shows_when_the_pointer_moves_on_and_the_newest_follows() {
        let f = fake();
        f.scrub.request((), 100);
        assert_eq!(f.started.recv_timeout(WAIT), Ok(100));
        f.scrub.request((), 200);
        f.scrub.request((), 300);
        f.go.send(()).unwrap();
        assert_eq!(f.shown.recv_timeout(WAIT), Ok(100));
        assert_eq!(f.started.recv_timeout(WAIT), Ok(300));
        f.go.send(()).unwrap();
        assert_eq!(f.shown.recv_timeout(WAIT), Ok(300));
        assert!(f.started.recv_timeout(QUIET).is_err());
    }

    #[test]
    fn a_keyframe_decoded_after_the_drag_ended_does_not_show() {
        let f = fake();
        f.scrub.request((), 100);
        assert_eq!(f.started.recv_timeout(WAIT), Ok(100));
        f.scrub.stop();
        f.go.send(()).unwrap();
        assert!(f.shown.recv_timeout(QUIET).is_err());
        f.scrub.request((), 100);
        assert_eq!(f.started.recv_timeout(WAIT), Ok(100));
        f.go.send(()).unwrap();
        assert_eq!(f.shown.recv_timeout(WAIT), Ok(100));
    }
}
