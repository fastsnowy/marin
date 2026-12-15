//! Frame samples for plugins that read video without changing it (`Marin.sampleFrames`): the video
//! thread copies a region of the frames it is about to show, before any filter, and the plugin gets
//! them all at once when enough are in or its time is up.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{YuvFrame, clip, crop};
use crate::api::{FrameSample, Region};

/// What a plugin asks to sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SampleRequest {
    pub region: Region,
    pub count: usize,
    /// The least time between two samples; zero takes every frame.
    pub every: Duration,
    /// When it gives up waiting and answers with what it has.
    pub timeout: Duration,
}

/// Where a request's samples go, once.
pub type SampleReply = Box<dyn FnOnce(Result<Vec<FrameSample>, String>) + Send>;

struct Pending {
    request: SampleRequest,
    samples: Vec<FrameSample>,
    next: Instant,
    deadline: Instant,
    reply: SampleReply,
}

/// Maximum concurrent pending `sampleFrames` requests accepted by [`Sampler`].
pub const MAX_PENDING: usize = 4;

/// The open requests. `offer` costs one atomic load while there are none.
#[derive(Default)]
pub struct Sampler {
    any: AtomicBool,
    pending: Mutex<Vec<Pending>>,
}

impl Sampler {
    pub fn add(&self, request: SampleRequest, reply: SampleReply) {
        let now = Instant::now();
        let mut all = self.pending.lock().unwrap();
        if all.len() >= MAX_PENDING {
            drop(all);
            reply(Err(format!("too many pending sampleFrames requests (max {MAX_PENDING})")));
            return;
        }
        let pending = Pending { request, samples: Vec::with_capacity(request.count), next: now, deadline: now + request.timeout, reply };
        all.push(pending);
        self.any.store(true, Ordering::Release);
    }

    /// Copies what each open request wants of `frame`, and answers those that have all they asked
    /// for or are out of time.
    pub fn offer(&self, frame: &YuvFrame<'_>, pts_ms: f64) {
        if !self.any.load(Ordering::Acquire) {
            return;
        }
        let now = Instant::now();
        let done = {
            let mut all = self.pending.lock().unwrap();
            for p in all.iter_mut().filter(|p| now >= p.next && p.samples.len() < p.request.count) {
                if let Some(region) = clip(p.request.region, frame.width, frame.height) {
                    p.samples.push(FrameSample { data: crop(frame, region), width: region.width, height: region.height, pts_ms });
                    p.next = now + p.request.every;
                }
            }
            self.take_done(&mut all, now)
        };
        answer(done);
    }

    /// Answers the requests out of time with what they have: while nothing plays, no frame comes to
    /// do it.
    pub fn expire(&self) {
        if !self.any.load(Ordering::Acquire) {
            return;
        }
        let done = self.take_done(&mut self.pending.lock().unwrap(), Instant::now());
        answer(done);
    }

    fn take_done(&self, all: &mut Vec<Pending>, now: Instant) -> Vec<Pending> {
        let done: Vec<Pending> = all.extract_if(.., |p| p.samples.len() >= p.request.count || now >= p.deadline).collect();
        self.any.store(!all.is_empty(), Ordering::Release);
        done
    }
}

fn answer(done: Vec<Pending>) {
    for p in done {
        (p.reply)(Ok(p.samples));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    fn frame(luma: u8) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        (vec![luma; 16 * 8], vec![128; 8 * 4], vec![128; 8 * 4])
    }

    fn offer(sampler: &Sampler, luma: u8, pts_ms: f64) {
        let (mut y, mut u, mut v) = frame(luma);
        sampler.offer(&YuvFrame { width: 16, height: 8, y: &mut y, u: &mut u, v: &mut v, y_stride: 16, uv_stride: 8 }, pts_ms);
    }

    fn request(sampler: &Sampler, count: usize, timeout: Duration) -> Arc<Mutex<Option<Vec<FrameSample>>>> {
        let got = Arc::new(Mutex::new(None));
        let sink = got.clone();
        let region = Region { x: 2, y: 2, width: 4, height: 2 };
        sampler.add(SampleRequest { region, count, every: Duration::ZERO, timeout }, Box::new(move |r| *sink.lock().unwrap() = r.ok()));
        got
    }

    #[test]
    fn a_request_gets_its_region_of_the_next_frames_once_it_has_them_all() {
        let sampler = Sampler::default();
        let got = request(&sampler, 2, Duration::from_secs(10));
        offer(&sampler, 50, 0.0);
        assert!(got.lock().unwrap().is_none());
        offer(&sampler, 60, 33.0);
        let samples = got.lock().unwrap().take().unwrap();
        assert_eq!(samples.iter().map(|s| (s.width, s.height, s.data.len(), s.data[0], s.pts_ms)).collect::<Vec<_>>(), [(4, 2, 12, 50, 0.0), (4, 2, 12, 60, 33.0)]);
        offer(&sampler, 70, 66.0);
        assert!(got.lock().unwrap().is_none(), "answered once");
    }

    #[test]
    fn a_request_out_of_time_gets_what_it_has() {
        let sampler = Sampler::default();
        let got = request(&sampler, 5, Duration::ZERO);
        sampler.expire();
        assert_eq!(got.lock().unwrap().take().unwrap().len(), 0);
    }

    #[test]
    fn rejects_requests_past_max_pending_until_slot_frees() {
        let sampler = Sampler::default();
        let region = Region { x: 2, y: 2, width: 4, height: 2 };
        let mut pending = Vec::new();
        for _ in 0..MAX_PENDING {
            pending.push(request(&sampler, 1, Duration::from_secs(10)));
        }
        let rejected = Arc::new(Mutex::new(None));
        let sink = rejected.clone();
        sampler.add(
            SampleRequest { region, count: 1, every: Duration::ZERO, timeout: Duration::from_secs(10) },
            Box::new(move |r| *sink.lock().unwrap() = Some(r)),
        );
        let err = rejected.lock().unwrap().take().expect("immediately rejected").unwrap_err();
        assert!(err.contains("too many"), "{err}");

        offer(&sampler, 42, 0.0);
        for slot in &pending {
            assert_eq!(slot.lock().unwrap().as_ref().unwrap().len(), 1);
        }
        let after = request(&sampler, 1, Duration::from_secs(10));
        offer(&sampler, 99, 33.0);
        assert_eq!(after.lock().unwrap().as_ref().unwrap()[0].data[0], 99);
    }
}
