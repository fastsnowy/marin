//! The viewing tuner: EpgTimerSrv starts an EpgDataCap_Bon per tuner id and keeps it running until
//! told to close it, even after every client is gone.

use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use futures_util::stream::{self, BoxStream};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::{Mutex, OwnedMutexGuard, watch};
use tokio::time::Instant;

use super::convert::ServiceKey;
use super::server::Server;
use super::wire;
use crate::Result;

const MAX_RELAY_RETRY: Duration = Duration::from_secs(1);
const RELEASE_ATTEMPTS: u32 = 3;
const MAX_CLOSE_RETRY: Duration = Duration::from_secs(60);
const READ_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub(super) struct Tuner {
    server: Server,
    id: i32,
    /// Held by the one stream that is viewing.
    seat: Arc<Mutex<()>>,
    /// Whether the server may have the tuner open. The lock keeps SET_CH and CLOSE in order.
    opened: Arc<Mutex<bool>>,
    /// Counts the streams that took the seat.
    views: watch::Sender<u64>,
    releases: watch::Sender<u64>,
}

impl Tuner {
    pub(super) fn new(server: Server, id: i32) -> Self {
        Self {
            server,
            id,
            seat: Arc::default(),
            // A marin that crashed may have left it open.
            opened: Arc::new(Mutex::new(true)),
            views: watch::Sender::new(0),
            releases: watch::Sender::new(0),
        }
    }

    pub(super) fn releases(&self) -> watch::Receiver<u64> {
        self.releases.subscribe()
    }

    /// Tunes to `key` and starts the relay, after the previous stream is gone. Dropping the
    /// future at any point leaves no tuner behind.
    pub(super) async fn view(
        self: &Arc<Self>,
        key: ServiceKey,
        released: watch::Receiver<u64>,
    ) -> Result<BoxStream<'static, Result<Bytes>>> {
        let seat = self.seat.clone().lock_owned().await;
        self.views.send_modify(|count| *count += 1);
        let lease = Lease {
            tuner: self.clone(),
            next_view: self.views.subscribe(),
            released: released.clone(),
            runtime: tokio::runtime::Handle::current(),
            _seat: seat,
        };
        let process = self.set_channel(key, released).await?;
        let socket = self.open_relay(process).await?;
        Ok(Relay {
            socket,
            buffer: BytesMut::new(),
            lease,
        }
        .into_stream())
    }

    async fn set_channel(
        self: &Arc<Self>,
        key: ServiceKey,
        mut released: watch::Receiver<u64>,
    ) -> Result<i32> {
        let mut opened = self.opened.clone().lock_owned().await;
        let socket = self.server.connect().await?;
        if released.has_changed().unwrap_or(true) {
            return Err(self.server.error(RELEASED));
        }
        *opened = true;
        let tuner = self.clone();
        // The server works through every request it got, so the lock is held until it answers even
        // when the caller has gone: streams started and abandoned meanwhile never ask.
        let tuning = tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = released.changed() => Err(tuner.server.error(RELEASED)),
                process = tuner.exchange_set_channel(socket, key, &mut opened) => process,
            }
        });
        tuning
            .await
            .unwrap_or_else(|e| Err(self.server.error(format!("選局が中断されました（{e}）"))))
    }

    async fn exchange_set_channel(
        &self,
        socket: TcpStream,
        key: ServiceKey,
        opened: &mut bool,
    ) -> Result<i32> {
        let mut info = 1i32.to_le_bytes().to_vec(); // the service ids are valid
        for id in [key.network, key.transport_stream, key.service] {
            info.extend(id.to_le_bytes());
        }
        for value in [1, self.id, 2] {
            // the next two are valid; tuner id; send over TCP
            info.extend(i32::to_le_bytes(value));
        }
        let info = wire::structure(&info);
        let timeout = self.server.timing.set_channel;
        let reply = self
            .server
            .exchange(socket, wire::NWTV_ID_SET_CH, &info, timeout)
            .await?;
        if reply.code != wire::SUCCESS {
            // The server has closed this id's previous tuner by the time it gives up.
            *opened = false;
            return Err(self.server.error(format!(
                "視聴用のチューナーを起動できません（応答コード {}）。チューナーがすべて使用中か、EpgTimerSrv 設定の「視聴に使用するBonDriver」にこのチャンネルを受信できる BonDriver がありません",
                reply.code
            )));
        }
        wire::Reader::new(&reply.body)
            .i32()
            .map_err(|e| self.server.malformed(e))
    }

    /// The relay is refused until EpgDataCap_Bon has opened its pipe, and after a retune until
    /// the server has let go of the previous relay, because the pipe takes one reader.
    async fn open_relay(&self, process: i32) -> Result<TcpStream> {
        let timing = &self.server.timing;
        let deadline = Instant::now() + timing.relay;
        let mut wait = timing.relay_retry;
        let mut failure = None;
        loop {
            let attempt = async {
                let mut socket = self.server.connect().await?;
                let (code, _) = self
                    .server
                    .send(&mut socket, wire::RELAY_VIEW_STREAM, &process.to_le_bytes())
                    .await?;
                Ok((code == wire::SUCCESS).then_some(socket))
            };
            match tokio::time::timeout_at(deadline, attempt).await {
                Ok(Ok(Some(socket))) => return Ok(socket),
                Ok(Ok(None)) => {
                    failure = Some(self.server.error(
                        "EpgDataCap_Bon から映像を受け取れません。EpgDataCap_Bon の「ネットワーク設定」で、TCP 送信の送信先に「SrvPipe」を追加してください",
                    ));
                }
                Ok(Err(e)) => failure = Some(e),
                Err(_) => {}
            }
            if Instant::now() + wait >= deadline {
                return Err(failure
                    .unwrap_or_else(|| self.server.error("映像の中継要求に応答がありません")));
            }
            tokio::time::sleep(wait).await;
            wait = (wait + timing.relay_retry).min(MAX_RELAY_RETRY);
        }
    }

    async fn close(&self, opened: &mut bool) {
        if *opened {
            let id = self.id.to_le_bytes();
            let timeout = self.server.timing.metadata;
            let answer = self.server.request(wire::NWTV_ID_CLOSE, &id, timeout);
            // Any answer will do: a failure means that this id has no tuner.
            *opened = answer.await.is_err();
        }
    }

    /// Closes the tuner once it has been unused for a while, however long the server is away.
    async fn close_unused(&self) {
        tokio::time::sleep(self.server.timing.linger).await;
        let mut pause = self.server.timing.close_retry;
        loop {
            {
                let mut opened = self.opened.lock().await;
                self.close(&mut opened).await;
                if !*opened {
                    return;
                }
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(MAX_CLOSE_RETRY);
        }
    }

    pub(super) async fn release(self: &Arc<Self>) {
        self.releases.send_modify(|count| *count += 1);
        let tuner = self.clone();
        let closing = async move {
            let mut opened = tuner.opened.lock().await;
            for _ in 0..RELEASE_ATTEMPTS {
                tuner.close(&mut opened).await;
                if !*opened {
                    return;
                }
                tokio::time::sleep(tuner.server.timing.close_retry).await;
            }
        };
        // Nothing is sent after the time is up: another client may have taken the id over by then.
        // A request already sent takes effect without waiting for its answer.
        let closing = tokio::time::timeout(self.server.timing.release, closing);
        let _ = tokio::spawn(closing).await;
    }
}

pub(super) const RELEASED: &str = "切断したため、視聴を中止しました";

/// The right to view. Dropping it closes the tuner after a while unless another stream took over
/// or [`Tuner::release`] closed it.
#[derive(Debug)]
struct Lease {
    tuner: Arc<Tuner>,
    next_view: watch::Receiver<u64>,
    released: watch::Receiver<u64>,
    /// Streams are dropped outside async code too.
    runtime: tokio::runtime::Handle,
    _seat: OwnedMutexGuard<()>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let tuner = self.tuner.clone();
        let (mut next_view, mut released) = (self.next_view.clone(), self.released.clone());
        self.runtime.spawn(async move {
            tokio::select! {
                biased;
                _ = next_view.changed() => {}
                _ = released.changed() => {}
                () = tuner.close_unused() => {}
            }
        });
    }
}

struct Relay {
    // Before the lease, so that the pipe is on its way to being free when the next stream starts.
    socket: TcpStream,
    buffer: BytesMut,
    lease: Lease,
}

impl Relay {
    fn into_stream(self) -> BoxStream<'static, Result<Bytes>> {
        stream::try_unfold(self, |mut relay| async move {
            if relay.buffer.capacity() < READ_BYTES / 4 {
                relay.buffer.reserve(READ_BYTES);
            }
            match relay.socket.read_buf(&mut relay.buffer).await {
                Ok(0) => Ok(None),
                Ok(_) => Ok(Some((relay.buffer.split().freeze(), relay))),
                Err(e) => Err(relay
                    .lease
                    .tuner
                    .server
                    .error(format!("映像の受信が途切れました（{e}）"))),
            }
        })
        .boxed()
    }
}
