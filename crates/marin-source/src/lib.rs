//! Mirakurun client: services, programs, tuners, the TS stream, and the event stream. Also the
//! EDCB client, [`Backend`] over the two, the external recorder client (EPGStation, KonomiTV) and
//! an HTTP Range reader for recorded files.

mod backend;
pub mod edcb;
pub mod epgstation;
pub mod konomitv;
pub mod range_stream;
pub mod recorder;
mod types;

use std::time::Duration;

use bytes::Bytes;
use futures_util::stream::BoxStream;
use futures_util::{StreamExt, TryStreamExt};
use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use url::Url;

pub use backend::{Backend, ServerUrl};
pub use range_stream::HttpRangeReader;
pub use recorder::{
    RecordedProgram, RecorderClient, RecorderError, RecorderInfo, RecorderKind, Reservation,
};
pub use types::*;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid Mirakurun base URL {input:?}: {reason}")]
    BaseUrl { input: String, reason: String },
    #[error("cannot reach {url}: {source}")]
    Connect { url: Url, source: reqwest::Error },
    #[error("{url} sent no response headers within {timeout:?}")]
    HeaderTimeout { url: Url, timeout: Duration },
    #[error("{url} returned HTTP {status}")]
    Status { url: Url, status: StatusCode },
    #[error("{url}: reading the body failed: {source}")]
    Body { url: Url, source: reqwest::Error },
    #[error("{url}: unexpected response shape: {source}")]
    Decode { url: Url, source: serde_json::Error },
    #[error("{url}: an event line exceeds {limit} bytes")]
    EventTooLong { url: Url, limit: usize },
    #[error("EDCB {url}: {reason}")]
    Edcb { url: String, reason: String },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Root of a Mirakurun API, always ending in `/api/`.
/// `http://host:40772`, `http://host:40772/api` and `http://proxy/mirakurun/api/` all parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseUrl(Url);

impl BaseUrl {
    pub fn parse(input: &str) -> Result<Self> {
        let invalid = |reason: String| Error::BaseUrl {
            input: input.to_owned(),
            reason,
        };
        let mut url = Url::parse(input).map_err(|e| invalid(e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(invalid(format!(
                "scheme {} is not http or https",
                url.scheme()
            )));
        }
        let path = url.path().trim_end_matches('/');
        let path = if path.ends_with("/api") {
            format!("{path}/")
        } else {
            format!("{path}/api/")
        };
        url.set_path(&path);
        url.set_query(None);
        url.set_fragment(None);
        Ok(Self(url))
    }

    fn endpoint(&self, path: &str) -> Url {
        self.0
            .join(path)
            .expect("relative API path joins onto an http base")
    }
}

impl std::fmt::Display for BaseUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Total request timeout for finite Mirakurun metadata endpoints (`services`, `programs`, `logo`,
/// `tuners`). For the infinite streaming endpoints (`stream`, `events`) it covers only the wait for
/// the response headers.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Longest event line [`Client::events`] buffers while waiting for its newline.
const MAX_EVENT_LINE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    base: BaseUrl,
    request_timeout: Duration,
}

impl Client {
    pub fn new(base: BaseUrl) -> Self {
        // ring instead of rustls' default aws-lc-rs: aws-lc-rs needs CMake and NASM and was the
        // slowest crate in the Windows build. ring has no post-quantum key exchange, hence the
        // deprecation; Mirakurun is reached over plain HTTP on the LAN anyway.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .user_agent(concat!("marin/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(30))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .expect("reqwest client with rustls builds");
        Self {
            http,
            base,
            request_timeout: REQUEST_TIMEOUT,
        }
    }

    #[cfg(test)]
    fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    pub fn base(&self) -> &BaseUrl {
        &self.base
    }

    pub async fn services(&self) -> Result<Vec<Service>> {
        self.get_json(self.base.endpoint("services")).await
    }

    /// Every service's programs in one request, much cheaper than one request per service: a
    /// server with 60 services and 8 days of EPG answers in about half a second.
    pub async fn programs(&self) -> Result<Vec<Program>> {
        self.get_json(self.base.endpoint("programs")).await
    }

    /// The service's logo as Mirakurun stores it: a PNG, usually 64x36. Only services with
    /// `has_logo_data` have one.
    pub async fn logo(&self, service: ServiceItemId) -> Result<Bytes> {
        let url = self.base.endpoint(&format!("services/{service}/logo"));
        let response = send(self.http.get(url.clone()).timeout(self.request_timeout), &url).await?;
        response
            .bytes()
            .await
            .map_err(|source| Error::Body { url, source })
    }

    pub async fn tuners(&self) -> Result<Vec<TunerDevice>> {
        self.get_json(self.base.endpoint("tuners")).await
    }

    /// Decoded MPEG-TS for one service, as raw chunks. Chunk boundaries do not align to packets.
    pub async fn stream(
        &self,
        service: ServiceItemId,
        priority: u32,
    ) -> Result<BoxStream<'static, Result<Bytes>>> {
        let mut url = self.base.endpoint(&format!("services/{service}/stream"));
        url.query_pairs_mut().append_pair("decode", "1");
        let request = self
            .http
            .get(url.clone())
            .header("X-Mirakurun-Priority", priority);
        let response = self.send_streaming(request, &url).await?;
        Ok(response
            .bytes_stream()
            .map_err(move |source| Error::Body {
                url: url.clone(),
                source,
            })
            .boxed())
    }

    /// `/api/events/stream`. Mirakurun frames it as a JSON array written one item per line
    /// (`[`, then `<event>` and `,` lines), so each non-separator line is one event.
    pub async fn events(&self) -> Result<BoxStream<'static, Result<Event>>> {
        let url = self.base.endpoint("events/stream");
        let request = self.http.get(url.clone());
        let body = self.send_streaming(request, &url).await?.bytes_stream();
        Ok(futures_util::stream::try_unfold(
            (body, Vec::<u8>::new(), url),
            |(mut body, mut buf, url)| async move {
                loop {
                    if let Some(end) = buf.iter().position(|&b| b == b'\n') {
                        let line = buf[..end].trim_ascii();
                        let event = if matches!(line, b"" | b"[" | b"," | b"]") {
                            None
                        } else {
                            Some(serde_json::from_slice(line).map_err(|source| {
                                Error::Decode {
                                    url: url.clone(),
                                    source,
                                }
                            })?)
                        };
                        buf.drain(..=end);
                        match event {
                            Some(event) => return Ok(Some((event, (body, buf, url)))),
                            None => continue,
                        }
                    }
                    if buf.len() > MAX_EVENT_LINE_BYTES {
                        return Err(Error::EventTooLong {
                            url,
                            limit: MAX_EVENT_LINE_BYTES,
                        });
                    }
                    match body.next().await {
                        Some(chunk) => {
                            buf.extend_from_slice(&chunk.map_err(|source| Error::Body {
                                url: url.clone(),
                                source,
                            })?)
                        }
                        None => return Ok(None),
                    }
                }
            },
        )
        .boxed())
    }

    /// [`send`] for an endless body: only the wait for the response headers is bounded.
    async fn send_streaming(
        &self,
        request: reqwest::RequestBuilder,
        url: &Url,
    ) -> Result<reqwest::Response> {
        let timeout = self.request_timeout;
        tokio::time::timeout(timeout, send(request, url))
            .await
            .unwrap_or_else(|_| {
                Err(Error::HeaderTimeout {
                    url: url.clone(),
                    timeout,
                })
            })
    }

    async fn get_json<T: DeserializeOwned>(&self, url: Url) -> Result<T> {
        let response = send(self.http.get(url.clone()).timeout(self.request_timeout), &url).await?;
        let body = response.bytes().await.map_err(|source| Error::Body {
            url: url.clone(),
            source,
        })?;
        serde_json::from_slice(&body).map_err(|source| Error::Decode { url, source })
    }
}

async fn send(request: reqwest::RequestBuilder, url: &Url) -> Result<reqwest::Response> {
    let response = request.send().await.map_err(|source| Error::Connect {
        url: url.clone(),
        source,
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(Error::Status {
            url: url.clone(),
            status,
        });
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[test]
    fn base_url_normalizes_to_api_root() {
        for input in [
            "http://h:40772",
            "http://h:40772/",
            "http://h:40772/api",
            "http://h:40772/api/",
        ] {
            assert_eq!(
                BaseUrl::parse(input).unwrap().to_string(),
                "http://h:40772/api/",
                "{input}"
            );
        }
        assert_eq!(
            BaseUrl::parse("http://p/mirakurun").unwrap().to_string(),
            "http://p/mirakurun/api/"
        );
        assert!(matches!(
            BaseUrl::parse("ftp://h"),
            Err(Error::BaseUrl { .. })
        ));
    }

    #[tokio::test]
    async fn metadata_requests_time_out_when_server_hangs() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });

        let base = BaseUrl::parse(&format!("http://{addr}")).unwrap();
        let default_client = Client::new(base);
        assert_eq!(default_client.request_timeout, REQUEST_TIMEOUT);

        let client = default_client.with_request_timeout(Duration::from_millis(150));

        let started = std::time::Instant::now();
        let err = client
            .services()
            .await
            .expect_err("stalled /api/services must time out");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "timeout took too long: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(&err, Error::Connect { source, .. } if source.is_timeout()),
            "expected timeout error, got {err:?}"
        );

        let started = std::time::Instant::now();
        let err = client
            .logo(ServiceItemId(1))
            .await
            .expect_err("stalled /api/services/1/logo must time out");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "timeout took too long: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(&err, Error::Connect { source, .. } if source.is_timeout()),
            "expected timeout error, got {err:?}"
        );

        server.abort();
    }

    const TEST_TIMEOUT: Duration = Duration::from_millis(200);

    /// A client of a server that reads each request and hands the socket to `respond`.
    async fn client_of<F>(respond: impl Fn(tokio::net::TcpStream) -> F + Send + 'static) -> Client
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    if socket.read_buf(&mut request).await.unwrap_or(0) == 0 {
                        break;
                    }
                }
                tokio::spawn(respond(socket));
            }
        });
        Client::new(BaseUrl::parse(&base).unwrap()).with_request_timeout(TEST_TIMEOUT)
    }

    const HEADERS: &[u8] = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";

    #[tokio::test]
    async fn streaming_requests_time_out_when_no_headers_arrive() {
        let client = client_of(|socket| async move {
            let _held = socket;
            std::future::pending::<()>().await;
        })
        .await;
        let started = std::time::Instant::now();
        let stream = client.stream(ServiceItemId(1), 0).await.err();
        assert!(
            matches!(stream, Some(Error::HeaderTimeout { .. })),
            "{stream:?}"
        );
        let events = client.events().await.err();
        assert!(
            matches!(events, Some(Error::HeaderTimeout { .. })),
            "{events:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn a_stream_outlives_the_request_timeout_once_headers_arrive() {
        let client = client_of(|mut socket| async move {
            socket.write_all(HEADERS).await.unwrap();
            for _ in 0..4 {
                tokio::time::sleep(TEST_TIMEOUT).await;
                socket.write_all(b"chunk").await.unwrap();
            }
        })
        .await;
        let started = std::time::Instant::now();
        let chunks: Vec<Bytes> = client
            .stream(ServiceItemId(1), 0)
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        assert_eq!(chunks.concat(), b"chunk".repeat(4));
        assert!(started.elapsed() >= TEST_TIMEOUT * 4);
    }

    #[tokio::test]
    async fn events_split_across_chunks_arrive_whole_and_in_order() {
        let client = client_of(|mut socket| async move {
            socket.write_all(HEADERS).await.unwrap();
            for part in [
                "[\n{\"resource\":\"job\",\"type\":\"upd",
                "ate\",\"data\":{},\"time\":1}\n,\n{\"resource\":\"job\",",
                "\"type\":\"create\",\"data\":{},\"time\":2}\r\n",
            ] {
                socket.write_all(part.as_bytes()).await.unwrap();
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        let events: Vec<Event> = client.events().await.unwrap().try_collect().await.unwrap();
        let kinds: Vec<EventType> = events.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [EventType::Update, EventType::Create]);
    }

    #[tokio::test]
    async fn an_endless_event_line_is_an_error() {
        let client = client_of(|mut socket| async move {
            let _ = socket.write_all(HEADERS).await;
            while socket.write_all(&[b'x'; 64 * 1024]).await.is_ok() {}
        })
        .await;
        let next = client.events().await.unwrap().next().await;
        assert!(
            matches!(next, Some(Err(Error::EventTooLong { .. }))),
            "{next:?}"
        );
    }
}
