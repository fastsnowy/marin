//! The selected frame through the capture filters as they are now, while a plugin changes them: a
//! worker decodes the frame once at full resolution without filters, then filters a copy on each
//! change, dropping requests a newer one has replaced.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, OnceLock};

use marin_buffer::RingBuffer;
use marin_capture::Target;
use marin_core::VideoFrame;
use marin_ts::Pid;

use super::preview::Overlay;

struct Req {
    token: u64,
    buffer: RingBuffer,
    target: Target,
    video_pid: Option<Pid>,
    overlay: Option<Overlay>,
}

enum Job {
    Show(Req),
    /// Drops the decoded frame, and the buffer it came from.
    Forget,
}

struct Refilter {
    token: Arc<AtomicU64>,
    jobs: Sender<Job>,
}

fn worker() -> &'static Refilter {
    static WORKER: OnceLock<Refilter> = OnceLock::new();
    WORKER.get_or_init(|| {
        let token = Arc::new(AtomicU64::new(0));
        let (jobs, rx) = mpsc::channel::<Job>();
        let current = token.clone();
        std::thread::Builder::new()
            .name("marin-capture-refilter".into())
            .spawn(move || {
                let filter = super::core().capture_filter();
                let mut raw: Option<(RingBuffer, Target, Option<Pid>, VideoFrame)> = None;
                while let Ok(mut job) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    let Job::Show(req) = job else {
                        raw = None;
                        continue;
                    };
                    if current.load(Ordering::Acquire) != req.token {
                        continue;
                    }
                    let same = |b: &RingBuffer, t: &Target, v: Option<Pid>| {
                        b.same(&req.buffer) && v == req.video_pid && t.pts == req.target.pts && t.read_before == req.target.read_before
                    };
                    if !raw.as_ref().is_some_and(|(b, t, v, _)| same(b, t, *v)) {
                        match marin_capture::decode_frame_with_video(&req.buffer, req.target, req.video_pid, None) {
                            Ok(frame) => raw = Some((req.buffer.clone(), req.target, req.video_pid, frame)),
                            Err(e) => {
                                eprintln!("marin: capture: refilter decode failed: {e}");
                                continue;
                            }
                        }
                    }
                    let Some((_, _, _, frame)) = &raw else { continue };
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

/// Shows frame `target` of the video on `video_pid` in `buffer` through the capture filters as they
/// are now, with `overlay`.
pub fn request(buffer: RingBuffer, target: Target, video_pid: Option<Pid>, overlay: Option<Overlay>) {
    let w = worker();
    let token = w.token.fetch_add(1, Ordering::AcqRel) + 1;
    let _ = w.jobs.send(Job::Show(Req { token, buffer, target, video_pid, overlay }));
}

/// Something else is shown now: nothing asked for so far shows, and the decoded frame goes.
pub fn cancel() {
    let w = worker();
    w.token.fetch_add(1, Ordering::AcqRel);
    let _ = w.jobs.send(Job::Forget);
}
