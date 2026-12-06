//! Timers and asynchronous host I/O for plugin instances.
//!
//! A plugin instance keeps no thread of its own. Its timers and in-flight requests live in an
//! [`Events`] queue next to the JS runtime:
//! - while a call into the plugin waits on a promise, [`drive`] runs due timers and finished
//!   requests in place until the promise settles or the call's deadline passes;
//! - between calls, the host's one [`Scheduler`] thread wakes when a timer is due or a request
//!   finishes and runs [`Plugin::pump`](crate::runtime::Plugin::pump) for that plugin.
//!
//! JS keeps the callbacks (`__marin_fire_timer(id)`, `__marin_complete(op, ok, value)`); Rust
//! only keeps ids, so nothing JS-owned outlives an instance.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rquickjs::{
    Array, Ctx, Error as JsError, Exception, Function, JsLifetime, Object, Promise, TypedArray,
    Value,
};

use crate::types::Response;

/// The shortest interval a repeating timer may have.
const MIN_INTERVAL: Duration = Duration::from_millis(1);
/// How soon the scheduler retries a plugin that was busy in a call.
const BUSY_RETRY: Duration = Duration::from_millis(5);

/// A finished request.
pub(crate) struct Done {
    op: u64,
    result: Result<Response, String>,
}

/// When a plugin next has work outside a call. Read by the scheduler without locking the
/// plugin; outlives instances.
#[derive(Default)]
pub(crate) struct Wake {
    next_timer: Mutex<Option<Instant>>,
    ready: AtomicBool,
}

impl Wake {
    pub(crate) fn due(&self, now: Instant) -> Option<Instant> {
        if self.ready.load(Ordering::Acquire) {
            return Some(now);
        }
        *self
            .next_timer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn clear(&self) {
        *self
            .next_timer
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.ready.store(false, Ordering::Release);
    }
}

/// Wakes the scheduler thread.
#[derive(Default)]
pub(crate) struct Signal {
    dirty: Mutex<bool>,
    cv: Condvar,
}

impl Signal {
    pub(crate) fn notify(&self) {
        *self.dirty.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.cv.notify_all();
    }

    fn wait(&self, timeout: Option<Duration>) {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if !*dirty {
            dirty = match timeout {
                Some(t) => {
                    self.cv
                        .wait_timeout(dirty, t)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self.cv.wait(dirty).unwrap_or_else(PoisonError::into_inner),
            };
        }
        *dirty = false;
    }
}

/// One instance's timers and in-flight requests.
pub(crate) struct Events {
    heap: BinaryHeap<Reverse<(Instant, u64, u32)>>,
    /// Live timers: id → (the heap entry that counts, repeat interval).
    active: HashMap<u32, (u64, Option<Duration>)>,
    seq: u64,
    next_op: u64,
    in_flight: usize,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    wake: Arc<Wake>,
    signal: Arc<Signal>,
    /// When the current call or pump must end.
    pub(crate) deadline: Option<Instant>,
    timed_out: Arc<AtomicBool>,
}

impl Events {
    pub(crate) fn new(wake: Arc<Wake>, signal: Arc<Signal>, timed_out: Arc<AtomicBool>) -> Self {
        let (tx, rx) = channel();
        Events {
            heap: BinaryHeap::new(),
            active: HashMap::new(),
            seq: 0,
            next_op: 1,
            in_flight: 0,
            tx,
            rx,
            wake,
            signal,
            deadline: None,
            timed_out,
        }
    }

    pub(crate) fn set_timer(&mut self, id: u32, delay: Duration, repeat: bool) {
        let Some(at) = Instant::now().checked_add(delay) else {
            return;
        };
        self.seq += 1;
        let interval = repeat.then(|| delay.max(MIN_INTERVAL));
        self.active.insert(id, (self.seq, interval));
        self.heap.push(Reverse((at, self.seq, id)));
    }

    pub(crate) fn clear_timer(&mut self, id: u32) {
        self.active.remove(&id);
    }

    fn drop_stale(&mut self) {
        while let Some(Reverse((_, seq, id))) = self.heap.peek() {
            if self.active.get(id).is_some_and(|(s, _)| s == seq) {
                break;
            }
            self.heap.pop();
        }
    }

    fn next_due(&mut self) -> Option<Instant> {
        self.drop_stale();
        self.heap.peek().map(|Reverse((at, _, _))| *at)
    }

    /// The id of a timer due at `now`, rescheduling it if it repeats.
    fn pop_due(&mut self, now: Instant) -> Option<u32> {
        let at = self.next_due()?;
        if at > now {
            return None;
        }
        let Reverse((_, _, id)) = self.heap.pop().expect("peeked");
        match self.active.get(&id).and_then(|(_, i)| *i) {
            Some(interval) => {
                if let Some(next_at) = now.checked_add(interval) {
                    self.seq += 1;
                    self.active.insert(id, (self.seq, Some(interval)));
                    self.heap.push(Reverse((next_at, self.seq, id)));
                } else {
                    self.active.remove(&id);
                }
            }
            None => {
                self.active.remove(&id);
            }
        }
        Some(id)
    }

    /// A new request id and the sender its result goes back on.
    pub(crate) fn start_op(&mut self) -> Completion {
        let op = self.next_op;
        self.next_op += 1;
        self.in_flight += 1;
        Completion {
            op,
            tx: self.tx.clone(),
            wake: self.wake.clone(),
            signal: self.signal.clone(),
        }
    }

    fn take_done(&mut self) -> Option<Done> {
        let done = self.rx.try_recv().ok()?;
        self.in_flight -= 1;
        Some(done)
    }

    fn wait_done(&mut self, timeout: Duration) -> Option<Done> {
        match self.rx.recv_timeout(timeout) {
            Ok(done) => {
                self.in_flight -= 1;
                Some(done)
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
        }
    }

    fn idle(&self) -> bool {
        self.active.is_empty() && self.in_flight == 0
    }

    /// Publishes when this instance next needs the scheduler.
    pub(crate) fn publish_wake(&mut self) {
        let next = self.next_due();
        *self
            .wake
            .next_timer
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = next;
        self.signal.notify();
    }
}

/// Where a worker sends one request's result.
pub(crate) struct Completion {
    op: u64,
    tx: Sender<Done>,
    wake: Arc<Wake>,
    signal: Arc<Signal>,
}

impl Completion {
    pub(crate) fn op(&self) -> u64 {
        self.op
    }

    pub(crate) fn finish(self, result: Result<Response, String>) {
        if self
            .tx
            .send(Done {
                op: self.op,
                result,
            })
            .is_ok()
        {
            self.wake.ready.store(true, Ordering::Release);
            self.signal.notify();
        }
    }
}

/// The instance's [`Events`], reachable from its JS context.
#[derive(Clone)]
pub(crate) struct EventsHandle(pub(crate) Arc<Mutex<Events>>);

unsafe impl<'js> JsLifetime<'js> for EventsHandle {
    type Changed<'to> = EventsHandle;
}

impl EventsHandle {
    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Events> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn of(ctx: &Ctx<'_>) -> rquickjs::Result<EventsHandle> {
        ctx.userdata::<EventsHandle>()
            .map(|h| h.clone())
            .ok_or_else(|| Exception::throw_internal(ctx, "the event queue is missing"))
    }
}

enum Task {
    Timer(u32),
    Done(Done),
}

/// Runs queued promise jobs until none is left.
fn drain_jobs(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    let (never, _resolve, _reject) = ctx.promise()?;
    match never.finish::<Value>() {
        Err(JsError::WouldBlock) | Ok(_) => Ok(()),
        Err(e) => Err(e),
    }
}

fn run(ctx: &Ctx<'_>, task: Task) -> rquickjs::Result<()> {
    match task {
        Task::Timer(id) => {
            let fire: Function = ctx.globals().get("__marin_fire_timer")?;
            fire.call::<_, ()>((id,))
        }
        Task::Done(Done { op, result }) => {
            let complete: Function = ctx.globals().get("__marin_complete")?;
            match result {
                Ok(resp) => {
                    let out = Object::new(ctx.clone())?;
                    out.set("status", resp.status as u32)?;
                    let headers = Array::new(ctx.clone())?;
                    for (i, (k, v)) in resp.headers.iter().enumerate() {
                        let pair = Array::new(ctx.clone())?;
                        pair.set(0, k.as_str())?;
                        pair.set(1, v.as_str())?;
                        headers.set(i, pair)?;
                    }
                    out.set("headers", headers)?;
                    out.set("body", TypedArray::<u8>::new_copy(ctx.clone(), &resp.body)?)?;
                    complete.call::<_, ()>((op as f64, true, out))
                }
                Err(msg) => complete.call::<_, ()>((op as f64, false, msg)),
            }
        }
    }
}

/// Runs `promise`'s jobs, timers and requests until it settles; fails when nothing pending can
/// settle it or the deadline passes.
pub(crate) fn drive<'js>(ctx: &Ctx<'js>, promise: &Promise<'js>) -> rquickjs::Result<Value<'js>> {
    let events = EventsHandle::of(ctx)?;
    loop {
        match promise.finish::<Value>() {
            Err(JsError::WouldBlock) => {}
            other => return other,
        }
        let now = Instant::now();
        let (task, wait, deadline) = {
            let mut ev = events.lock();
            let deadline = ev.deadline;
            if let Some(done) = ev.take_done() {
                (Some(Task::Done(done)), None, deadline)
            } else if let Some(id) = ev.pop_due(now) {
                (Some(Task::Timer(id)), None, deadline)
            } else if ev.idle() {
                return Err(Exception::throw_message(
                    ctx,
                    "the returned promise never settled: no timer or request is pending that \
                     could settle it",
                ));
            } else {
                (None, ev.next_due(), deadline)
            }
        };
        if let Some(task) = task {
            run(ctx, task)?;
            continue;
        }
        let until = match (wait, deadline) {
            (Some(w), Some(d)) => w.min(d),
            (Some(w), None) => w,
            (None, Some(d)) => d,
            (None, None) => now + Duration::from_secs(60),
        };
        if deadline.is_some_and(|d| d <= now) {
            let ev = events.lock();
            ev.timed_out.store(true, Ordering::Relaxed);
            return Err(Exception::throw_message(ctx, "the call ran out of time"));
        }
        let got = events
            .lock()
            .wait_done(until.saturating_duration_since(now));
        if let Some(done) = got {
            run(ctx, Task::Done(done))?;
        }
    }
}

/// Runs every timer due now and every finished request, with their promise jobs. Used between
/// calls; returns once nothing more is ready.
pub(crate) fn pump(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    let events = EventsHandle::of(ctx)?;
    events.lock().wake.ready.store(false, Ordering::Release);
    loop {
        drain_jobs(ctx)?;
        let task = {
            let mut ev = events.lock();
            match ev.take_done() {
                Some(done) => Some(Task::Done(done)),
                None => ev.pop_due(Instant::now()).map(Task::Timer),
            }
        };
        match task {
            Some(task) => run(ctx, task)?,
            None => return Ok(()),
        }
    }
}

/// Something the scheduler can run between calls.
pub(crate) trait Pumped: Send + Sync {
    fn wake(&self) -> &Wake;
    /// When this plugin next needs [`pump`](Self::pump), including timers, finished requests, or a
    /// scheduled restart.
    fn due(&self, now: Instant) -> Option<Instant> {
        self.wake().due(now)
    }
    /// Runs ready work; false when the plugin was busy and should be retried soon.
    fn pump(&self) -> bool;
}

/// The host's one thread that runs plugin timers and request callbacks between calls.
pub(crate) struct Scheduler {
    signal: Arc<Signal>,
    plugins: Mutex<Vec<Weak<dyn Pumped>>>,
    stop: AtomicBool,
}

impl Scheduler {
    pub(crate) fn start(signal: Arc<Signal>) -> (Arc<Scheduler>, JoinHandle<()>) {
        let s = Arc::new(Scheduler {
            signal,
            plugins: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
        });
        let worker = s.clone();
        let handle = std::thread::Builder::new()
            .name("marin-plugin-timers".into())
            .spawn(move || worker.run())
            .expect("spawn the plugin timer thread");
        (s, handle)
    }

    pub(crate) fn add(&self, plugin: Weak<dyn Pumped>) {
        self.plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(plugin);
        self.signal.notify();
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.signal.notify();
    }

    fn run(&self) {
        while !self.stop.load(Ordering::Acquire) {
            let plugins: Vec<Arc<dyn Pumped>> = {
                let mut list = self.plugins.lock().unwrap_or_else(PoisonError::into_inner);
                list.retain(|w| w.strong_count() > 0);
                list.iter().filter_map(Weak::upgrade).collect()
            };
            let mut next: Option<Instant> = None;
            for p in plugins {
                let now = Instant::now();
                let due = match p.due(now) {
                    Some(at) if at <= now => {
                        if p.pump() {
                            p.due(Instant::now())
                        } else {
                            Some(now + BUSY_RETRY)
                        }
                    }
                    other => other,
                };
                if let Some(at) = due {
                    next = Some(next.map_or(at, |n| n.min(at)));
                }
            }
            let timeout = next.map(|at| at.saturating_duration_since(Instant::now()));
            if timeout == Some(Duration::ZERO) {
                continue;
            }
            self.signal.wait(timeout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events() -> Events {
        Events::new(Arc::default(), Arc::default(), Arc::default())
    }

    #[test]
    fn timers_fire_in_due_order_and_cleared_ones_never_do() {
        let mut ev = events();
        ev.set_timer(1, Duration::from_millis(20), false);
        ev.set_timer(2, Duration::ZERO, false);
        ev.set_timer(3, Duration::ZERO, false);
        ev.clear_timer(3);
        let later = Instant::now() + Duration::from_millis(50);
        assert_eq!(ev.pop_due(later), Some(2));
        assert_eq!(ev.pop_due(later), Some(1));
        assert_eq!(ev.pop_due(later), None);
        assert!(ev.idle());
    }

    #[test]
    fn an_interval_reschedules_until_cleared() {
        let mut ev = events();
        ev.set_timer(7, Duration::from_millis(10), true);
        let t = Instant::now() + Duration::from_millis(15);
        assert_eq!(ev.pop_due(t), Some(7));
        assert_eq!(ev.pop_due(t), None, "next run is 10 ms after the last one");
        assert_eq!(ev.pop_due(t + Duration::from_millis(10)), Some(7));
        ev.clear_timer(7);
        assert_eq!(ev.pop_due(t + Duration::from_secs(1)), None);
        assert!(ev.idle());
    }

    #[test]
    fn set_timer_with_huge_delay_does_not_panic() {
        let mut ev = events();
        ev.set_timer(1, Duration::MAX, false);
        ev.set_timer(2, Duration::MAX, true);
        assert!(ev.idle());
    }

    #[test]
    fn a_finished_request_comes_back_once() {
        let mut ev = events();
        let c = ev.start_op();
        assert!(!ev.idle());
        let op = c.op();
        c.finish(Err("nope".into()));
        let done = ev.take_done().unwrap();
        assert_eq!(done.op, op);
        assert!(ev.idle());
        assert!(ev.take_done().is_none());
    }
}
