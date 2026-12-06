//! A small pool of threads that run plugins' blocking host I/O (such as `fetch`) off the JS
//! thread. Results go back through each request's [`Completion`](crate::event_loop::Completion).

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

const WORKERS: usize = 4;

type Job = Box<dyn FnOnce() + Send>;

/// Threads start on the first job and stop when the pool is dropped.
#[derive(Default)]
pub(crate) struct IoPool {
    tx: OnceLock<Mutex<Sender<Job>>>,
}

impl IoPool {
    pub(crate) fn submit(&self, job: impl FnOnce() + Send + 'static) {
        let tx = self.tx.get_or_init(|| {
            let (tx, rx) = channel::<Job>();
            let rx = Arc::new(Mutex::new(rx));
            for i in 0..WORKERS {
                let rx = rx.clone();
                std::thread::Builder::new()
                    .name(format!("marin-plugin-io-{i}"))
                    .spawn(move || worker(&rx))
                    .expect("spawn a plugin I/O thread");
            }
            Mutex::new(tx)
        });
        // Workers only exit once the sender is gone, so sending cannot fail here.
        let _ = tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(Box::new(job));
    }
}

fn worker(rx: &Mutex<Receiver<Job>>) {
    loop {
        let job = match rx.lock().unwrap_or_else(PoisonError::into_inner).recv() {
            Ok(job) => job,
            Err(_) => return,
        };
        job();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_run_on_pool_threads() {
        let pool = IoPool::default();
        let (tx, rx) = channel();
        for i in 0..8 {
            let tx = tx.clone();
            pool.submit(move || {
                let name = std::thread::current().name().unwrap_or("").to_string();
                tx.send((i, name)).unwrap();
            });
        }
        let mut got: Vec<_> = (0..8).map(|_| rx.recv().unwrap()).collect();
        got.sort();
        assert_eq!(got.len(), 8);
        assert!(got.iter().all(|(_, n)| n.starts_with("marin-plugin-io-")));
    }
}
