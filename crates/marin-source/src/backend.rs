//! The live TV servers marin plays from, behind one interface.

use bytes::Bytes;
use futures_util::stream::BoxStream;

use crate::{BaseUrl, Client, Result, Service, ServiceItemId};

/// The address of a live TV server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerUrl {
    Mirakurun(BaseUrl),
}

impl ServerUrl {
    pub fn parse(input: &str) -> Result<Self> {
        BaseUrl::parse(input).map(Self::Mirakurun)
    }
}

impl std::fmt::Display for ServerUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mirakurun(url) => url.fmt(f),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Backend {
    Mirakurun(Client),
}

impl Backend {
    pub fn new(url: ServerUrl) -> Self {
        match url {
            ServerUrl::Mirakurun(url) => Self::Mirakurun(Client::new(url)),
        }
    }

    pub fn url(&self) -> ServerUrl {
        match self {
            Self::Mirakurun(client) => ServerUrl::Mirakurun(client.base().clone()),
        }
    }

    pub async fn services(&self) -> Result<Vec<Service>> {
        match self {
            Self::Mirakurun(client) => client.services().await,
        }
    }

    /// The service's logo as a PNG. Only services with `has_logo_data` have one.
    pub async fn logo(&self, id: ServiceItemId) -> Result<Bytes> {
        match self {
            Self::Mirakurun(client) => client.logo(id).await,
        }
    }

    /// The service's MPEG-TS as raw chunks. Chunk boundaries do not align to packets.
    pub async fn stream(
        &self,
        service: ServiceItemId,
    ) -> Result<BoxStream<'static, Result<Bytes>>> {
        match self {
            Self::Mirakurun(client) => client.stream(service, 0).await,
        }
    }

    /// What capture metadata and logs call the service's stream.
    pub fn stream_name(&self, service: ServiceItemId) -> String {
        format!("{}services/{service}/stream", self.url())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mirakurun_stream_is_named_by_its_url() {
        let url = ServerUrl::parse("http://h:40772").unwrap();
        let backend = Backend::new(url.clone());
        assert_eq!(backend.url(), url);
        assert_eq!(
            backend.stream_name(ServiceItemId(3273601024)),
            "http://h:40772/api/services/3273601024/stream"
        );
    }
}
