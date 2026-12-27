//! The live TV servers marin plays from, behind one interface.

use bytes::Bytes;
use futures_util::stream::BoxStream;

use crate::edcb::{EdcbClient, EdcbUrl};
use crate::{BaseUrl, Client, Error, Result, Service, ServiceItemId};

/// The address of a live TV server: `http(s)://` is a Mirakurun, `tcp://` an EDCB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerUrl {
    Mirakurun(BaseUrl),
    Edcb(EdcbUrl),
}

impl ServerUrl {
    pub fn parse(input: &str) -> Result<Self> {
        let scheme = input.split_once(':').map_or("", |(scheme, _)| scheme);
        if scheme.trim().eq_ignore_ascii_case("tcp") {
            EdcbUrl::parse(input).map(Self::Edcb)
        } else {
            BaseUrl::parse(input).map(Self::Mirakurun)
        }
    }
}

impl std::fmt::Display for ServerUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mirakurun(url) => url.fmt(f),
            Self::Edcb(url) => url.fmt(f),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Backend {
    Mirakurun(Client),
    Edcb(EdcbClient),
}

impl Backend {
    /// `edcb_tuner_id` names the viewing tuner to use on an EDCB; it is not called for others.
    pub fn new(url: ServerUrl, edcb_tuner_id: impl FnOnce() -> i32) -> Self {
        match url {
            ServerUrl::Mirakurun(url) => Self::Mirakurun(Client::new(url)),
            ServerUrl::Edcb(url) => Self::Edcb(EdcbClient::new(url, edcb_tuner_id())),
        }
    }

    pub fn url(&self) -> ServerUrl {
        match self {
            Self::Mirakurun(client) => ServerUrl::Mirakurun(client.base().clone()),
            Self::Edcb(client) => ServerUrl::Edcb(client.url().clone()),
        }
    }

    pub async fn services(&self) -> Result<Vec<Service>> {
        match self {
            Self::Mirakurun(client) => client.services().await,
            Self::Edcb(client) => client.services().await,
        }
    }

    /// The service's logo as a PNG. Only services with `has_logo_data` have one; no EDCB service
    /// does.
    pub async fn logo(&self, id: ServiceItemId) -> Result<Bytes> {
        match self {
            Self::Mirakurun(client) => client.logo(id).await,
            Self::Edcb(client) => Err(Error::Edcb {
                url: client.url().to_string(),
                reason: format!("サービス {id} のロゴはありません"),
            }),
        }
    }

    /// The service's MPEG-TS as raw chunks. Chunk boundaries do not align to packets. An EDCB
    /// stream may start with what is left of the service tuned before.
    pub async fn stream(
        &self,
        service: ServiceItemId,
    ) -> Result<BoxStream<'static, Result<Bytes>>> {
        match self {
            Self::Mirakurun(client) => client.stream(service, 0).await,
            Self::Edcb(client) => client.stream(service).await,
        }
    }

    /// What capture metadata and logs call the service's stream.
    pub fn stream_name(&self, service: ServiceItemId) -> String {
        format!("{}services/{service}/stream", self.url())
    }

    /// Closes the tuner now if this backend holds one between streams.
    pub async fn release(&self) {
        match self {
            Self::Mirakurun(_) => {}
            Self::Edcb(client) => client.release().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scheme_picks_the_server_and_display_does_not_depend_on_how_it_was_typed() {
        for (input, shown) in [
            ("http://h:40772", "http://h:40772/api/"),
            ("https://proxy/mirakurun", "https://proxy/mirakurun/api/"),
        ] {
            let url = ServerUrl::parse(input).unwrap();
            assert!(matches!(url, ServerUrl::Mirakurun(_)), "{input}");
            assert_eq!(url.to_string(), shown);
            assert_eq!(ServerUrl::parse(shown).unwrap(), url);
        }
        for input in ["tcp://h", "tcp://h/", "TCP://h:4510", "tcp://h:4510/"] {
            let url = ServerUrl::parse(input).unwrap();
            assert!(matches!(url, ServerUrl::Edcb(_)), "{input}");
            assert_eq!(url.to_string(), "tcp://h:4510/", "{input}");
        }
        assert_eq!(
            ServerUrl::parse("tcp://[::1]:4511").unwrap().to_string(),
            "tcp://[::1]:4511/"
        );
    }

    #[test]
    fn other_addresses_are_errors() {
        for input in [
            "",
            "h:4510",
            "192.168.0.2:4510",
            "ftp://h",
            "tcp://",
            "tcp:",
        ] {
            assert!(ServerUrl::parse(input).is_err(), "{input}");
        }
    }

    #[test]
    fn a_mirakurun_stream_is_named_by_its_url_and_needs_no_tuner_id() {
        let url = ServerUrl::parse("http://h:40772").unwrap();
        let backend = Backend::new(url.clone(), || panic!("a Mirakurun has no tuner id"));
        assert_eq!(backend.url(), url);
        assert_eq!(
            backend.stream_name(ServiceItemId(3273601024)),
            "http://h:40772/api/services/3273601024/stream"
        );
    }
}
