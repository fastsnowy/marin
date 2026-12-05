//! Keeps the programme guide fresh on a background thread: one request for every programme, then
//! Mirakurun's event stream. Playback never waits for it.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use marin_guide::Guide;
use marin_source::{Client, Event};

/// How long to wait before reconnecting after the server drops the event stream or fails.
const RETRY: Duration = Duration::from_secs(5);

pub enum Feed {
    /// A whole new guide: the first load, and every reload after a reconnect.
    Loaded(Guide),
    /// A change after the last load, in the order the server sent it.
    Event(Event),
    /// The load or the event stream failed; the thread retries.
    Failed(String),
}

/// Starts the thread. It stops when the receiver is dropped.
pub fn spawn(client: Client, launched: Instant) -> mpsc::Receiver<Feed> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("marin-guide".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
            runtime.block_on(async {
                loop {
                    let error = match follow(&client, &tx, launched).await {
                        Ok(Gone::Receiver) => return,
                        Ok(Gone::Server) => "the server closed the event stream".to_owned(),
                        Err(e) => e.to_string(),
                    };
                    eprintln!("marin: guide: {error}");
                    if tx.send(Feed::Failed(error)).is_err() {
                        return;
                    }
                    tokio::time::sleep(RETRY).await;
                }
            });
        })
        .expect("spawn guide thread");
    rx
}

enum Gone {
    Receiver,
    Server,
}

/// Loads the guide, then forwards events until one side goes away. The event stream opens
/// before the programmes are fetched, so no change between the two is lost; events that repeat
/// what the load already holds are harmless, since applying them is idempotent.
async fn follow(client: &Client, tx: &mpsc::Sender<Feed>, launched: Instant) -> Result<Gone, marin_source::Error> {
    let mut events = client.events().await?;
    let started = Instant::now();
    let services = client.services().await?;
    let programs = client.programs().await?;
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
    if tx.send(Feed::Loaded(guide)).is_err() {
        return Ok(Gone::Receiver);
    }
    while let Some(event) = events.next().await {
        if tx.send(Feed::Event(event?)).is_err() {
            return Ok(Gone::Receiver);
        }
    }
    Ok(Gone::Server)
}
