//! Client of EDCB's EpgTimerSrv (xtne6f fork) over CtrlCmd TCP: channels, programme guide, live TS.

mod convert;
mod server;
#[cfg(test)]
mod tests;
mod tuner;
mod url;
mod wire;

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream::BoxStream;

use self::convert::{ListedService, ServiceKey};
use self::server::Server;
use self::tuner::Tuner;
pub use self::url::EdcbUrl;
use crate::{Program, Result, Service, ServiceItemId};

#[derive(Debug, Clone, Copy)]
struct Timing {
    connect: Duration,
    metadata: Duration,
    /// For one service's programmes.
    programs: Duration,
    /// Starting EpgDataCap_Bon and its BonDriver takes seconds.
    set_channel: Duration,
    /// How long to keep asking for the relay, and the first pause between two attempts.
    relay: Duration,
    relay_retry: Duration,
    /// How long an unused tuner stays open for the next stream to retune.
    linger: Duration,
    /// The first pause after a CLOSE that failed.
    close_retry: Duration,
    release: Duration,
}

const TIMING: Timing = Timing {
    connect: Duration::from_secs(5),
    metadata: Duration::from_secs(15),
    programs: Duration::from_secs(30),
    set_channel: Duration::from_secs(20),
    relay: Duration::from_secs(10),
    relay_retry: Duration::from_millis(100),
    linger: Duration::from_secs(3),
    close_retry: Duration::from_millis(500),
    release: Duration::from_secs(2),
};

/// Cheap to clone; the clones share one tuner.
#[derive(Debug, Clone)]
pub struct EdcbClient {
    server: Server,
    tuner: Arc<Tuner>,
    /// In the server's order.
    channels: Arc<RwLock<Arc<Vec<ListedService>>>>,
}

impl EdcbClient {
    /// `tuner_id` names the tuner this client opens on the server. Clients that view at the same
    /// time need different ids.
    pub fn new(url: EdcbUrl, tuner_id: i32) -> Self {
        Self::with_timing(url, tuner_id, TIMING)
    }

    fn with_timing(url: EdcbUrl, tuner_id: i32, timing: Timing) -> Self {
        let server = Server { url, timing };
        Self {
            tuner: Arc::new(Tuner::new(server.clone(), tuner_id)),
            server,
            channels: Arc::default(),
        }
    }

    pub fn url(&self) -> &EdcbUrl {
        &self.server.url
    }

    pub async fn services(&self) -> Result<Vec<Service>> {
        let mut listed = self.load_channels().await?.to_vec();
        let lacks_key = |s: &ListedService| s.remote_control_key.is_none() && s.is_terrestrial();
        if listed.iter().any(lacks_key) {
            let keys = self.remote_control_keys().await;
            for service in listed.iter_mut().filter(|s| lacks_key(s)) {
                let stream = (service.key.network, service.key.transport_stream);
                service.remote_control_key = keys.get(&stream).copied();
            }
        }
        Ok(listed.into_iter().map(Service::from).collect())
    }

    /// The programmes of every TV service. Fails while the server is still loading its guide.
    pub async fn programs(&self) -> Result<Vec<Program>> {
        let mut channels = self.known_channels();
        if channels.is_empty() {
            channels = self.load_channels().await?;
        }
        let mut programs = Vec::new();
        // The server does nothing else while it sends an answer, so a whole guide in one would
        // hold up tuning.
        for service in channels.iter().filter(|s| s.is_tv()) {
            programs.extend(self.programs_of(service.key).await?);
        }
        Ok(programs)
    }

    async fn programs_of(&self, key: ServiceKey) -> Result<Vec<Program>> {
        let wanted = key.guide_key();
        // Asked for a service once, the server answers with an error when it has no programmes;
        // asked twice, with an empty list.
        let query = wire::i64_vector(&[0, wanted, 0, wanted, 1, i64::MAX]);
        let reply = self
            .server
            .request(wire::ENUM_PG_INFO_EX, &query, self.server.timing.programs)
            .await?;
        if reply.code != wire::SUCCESS {
            return Err(self.server.error(format!(
                "番組表を取得できません（応答コード {}）。EpgTimerSrv が番組情報を読み込み終わるまで待ってください",
                reply.code
            )));
        }
        convert::programs(&reply.body, |found| found == key).map_err(|e| self.server.malformed(e))
    }

    /// The service's MPEG-TS as EpgDataCap_Bon sends it, in raw chunks. Waits until this client's
    /// previous stream is dropped, then retunes the same tuner; right after a retune the chunks
    /// may still carry the previous service. [`Self::release`] cancels a call that is waiting.
    pub async fn stream(
        &self,
        service: ServiceItemId,
    ) -> Result<BoxStream<'static, Result<Bytes>>> {
        let mut releases = self.tuner.releases();
        let released = releases.clone();
        tokio::select! {
            biased;
            _ = releases.changed() => Err(self.server.error(tuner::RELEASED)),
            stream = async {
                let key = self.service_key(service).await?;
                self.tuner.view(key, released).await
            } => stream,
        }
    }

    /// Closes the tuner now, ending a running stream, unless it is known to be closed: a crashed
    /// marin may have left one open under this id. Returns within 2 seconds even when the server
    /// does not answer.
    pub async fn release(&self) {
        self.tuner.release().await;
    }

    fn known_channels(&self) -> Arc<Vec<ListedService>> {
        self.channels
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn load_channels(&self) -> Result<Arc<Vec<ListedService>>> {
        let reply = self
            .server
            .request(
                wire::FILE_COPY,
                &wire::string("ChSet5.txt"),
                self.server.timing.metadata,
            )
            .await?;
        let listed = match reply.code {
            wire::SUCCESS => convert::channel_list(&reply.body),
            _ => Vec::new(),
        };
        if listed.is_empty() {
            return Err(self.server.error(format!(
                "チャンネルリストがありません（応答コード {}）。EpgDataCap_Bon でチャンネルスキャンをしてから EpgTimerSrv を再起動してください",
                reply.code
            )));
        }
        let listed = Arc::new(listed);
        *self
            .channels
            .write()
            .unwrap_or_else(PoisonError::into_inner) = listed.clone();
        Ok(listed)
    }

    async fn service_key(&self, service: ServiceItemId) -> Result<ServiceKey> {
        let find = |channels: &[ListedService]| {
            let mut keys = channels.iter().map(|s| s.key);
            keys.find(|key| key.id() == service)
        };
        if let Some(key) = find(&self.known_channels()) {
            return Ok(key);
        }
        find(&self.load_channels().await?).ok_or_else(|| {
            self.server.error(format!(
                "サービス {service} が EDCB のチャンネルリストにありません"
            ))
        })
    }

    /// Only services with programme data have one, so this is a fallback for servers whose
    /// channel list has no such column.
    async fn remote_control_keys(&self) -> HashMap<(u16, u16), u8> {
        let request = self
            .server
            .request(wire::ENUM_SERVICE, &[], self.server.timing.metadata);
        match request.await {
            Ok(reply) if reply.code == wire::SUCCESS => {
                convert::remote_control_keys(&reply.body).unwrap_or_default()
            }
            _ => HashMap::new(),
        }
    }
}
