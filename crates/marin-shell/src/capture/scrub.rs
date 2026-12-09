//! The keyframe preview shown while the timeshift bar is dragged: a worker decodes the keyframe
//! nearest the pointer, dropping requests a newer one has replaced, and shows it unless the drag
//! ended first.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

struct Req<B> {
    generation: u64,
    source: B,
    offset: u64,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    generation: u64,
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
                    if worker.lock().unwrap().generation != req.generation {
                        continue;
                    }
                    let Some(picture) = decode(&req.source, req.offset, req.cancel.clone()) else { continue };
                    let state = worker.lock().unwrap();
                    if state.generation == req.generation {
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
        state.cancel.store(true, Ordering::Release);
        state.generation += 1;
        state.offset = Some(offset);
        state.cancel = Arc::new(AtomicBool::new(false));
        let _ = self.jobs.send(Req { generation: state.generation, source, offset, cancel: state.cancel.clone() });
    }

    /// Ends the drag: nothing asked for so far shows.
    pub fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        state.cancel.store(true, Ordering::Release);
        state.generation += 1;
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
