//! The selected frame through the capture filters as they are now, while a plugin changes them: a
//! worker decodes the frame once at full resolution without filters, then filters a copy on each
//! change, dropping requests a newer one has replaced.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, OnceLock};

use marin_buffer::RingBuffer;
use marin_capture::Target;
use marin_core::VideoFrame;

use super::preview::Overlay;

struct Req {
    token: u64,
    buffer: RingBuffer,
    target: Target,
    overlay: Option<Overlay>,
}

struct Refilter {
    token: Arc<AtomicU64>,
    jobs: Sender<Req>,
}

fn worker() -> &'static Refilter {
    static WORKER: OnceLock<Refilter> = OnceLock::new();
    WORKER.get_or_init(|| {
        let token = Arc::new(AtomicU64::new(0));
        let (jobs, rx) = mpsc::channel::<Req>();
        let current = token.clone();
        std::thread::Builder::new()
            .name("marin-capture-refilter".into())
            .spawn(move || {
                let filter = super::core().capture_filter();
                let mut raw: Option<(Target, VideoFrame)> = None;
                while let Ok(mut req) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        req = newer;
                    }
                    if current.load(Ordering::Acquire) != req.token {
                        continue;
                    }
                    let same = |t: &Target| t.pts == req.target.pts && t.read_before == req.target.read_before;
                    if !raw.as_ref().is_some_and(|(t, _)| same(t)) {
                        match marin_capture::decode_frame(&req.buffer, req.target) {
                            Ok(frame) => raw = Some((req.target, frame)),
                            Err(e) => {
                                eprintln!("marin: capture: refilter decode failed: {e}");
                                continue;
                            }
                        }
                    }
                    let Some((_, frame)) = &raw else { continue };
                    let mut frame = frame.clone();
                    if let Some(filter) = &filter {
                        filter(&mut frame);
                    }
                    if current.load(Ordering::Acquire) == req.token
                        && let Some(p) = super::preview()
                    {
                        println!("capture: refiltered pts={}", frame.pts.ticks());
                        p.show(&frame, req.overlay);
                    }
                }
            })
            .expect("spawn capture refilter thread");
        Refilter { token, jobs }
    })
}

/// Shows frame `target` of `buffer` through the capture filters as they are now, with `overlay`.
pub fn request(buffer: RingBuffer, target: Target, overlay: Option<Overlay>) {
    let w = worker();
    let token = w.token.fetch_add(1, Ordering::AcqRel) + 1;
    let _ = w.jobs.send(Req { token, buffer, target, overlay });
}

/// Something else is shown now: nothing asked for so far shows.
pub fn cancel() {
    worker().token.fetch_add(1, Ordering::AcqRel);
}
