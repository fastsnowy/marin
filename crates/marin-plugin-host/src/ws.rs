//! `marin.ws`: blocking WebSocket clients a plugin opens to hosts in `permissions.hosts` (the
//! same allowlist as `marin.http`). `wss://` uses rustls with the ring provider and the
//! webpki root store.

use std::collections::BTreeMap;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use crate::manifest::HostPattern;
use crate::types::{WsError, WsMessage};

/// Most connections one plugin instance may hold open.
pub const MAX_CONNECTIONS: usize = 8;
/// Largest message or frame accepted from a server.
pub const MAX_MESSAGE: usize = 4 << 20;

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

/// One plugin instance's open WebSockets. Dropping it closes them all.
pub struct WsPool {
    hosts: Vec<HostPattern>,
    conns: BTreeMap<u32, Socket>,
    next: u32,
}

impl WsPool {
    /// `hosts` is the plugin's `permissions.hosts`.
    pub fn new(hosts: Vec<HostPattern>) -> Self {
        WsPool {
            hosts,
            conns: BTreeMap::new(),
            next: 1,
        }
    }

    /// Opens `url` (`ws://` or `wss://`) and returns its handle once the handshake is done.
    pub fn connect(
        &mut self,
        url: &str,
        headers: &[(String, String)],
        timeout: Duration,
    ) -> Result<u32, WsError> {
        let parsed = url::Url::parse(url).map_err(|e| WsError::Invalid(format!("{url}: {e}")))?;
        if !matches!(parsed.scheme(), "ws" | "wss") {
            return Err(WsError::Invalid(format!(
                "{url}: only ws and wss are allowed"
            )));
        }
        let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
        let port = parsed.port_or_known_default();
        if !self.hosts.iter().any(|p| p.matches(&host, port)) {
            return Err(WsError::Denied(match port {
                Some(p) => format!("{host}:{p}"),
                None => host,
            }));
        }
        if self.conns.len() >= MAX_CONNECTIONS {
            return Err(WsError::TooMany);
        }
        let mut request = parsed
            .as_str()
            .into_client_request()
            .map_err(|e| WsError::Invalid(e.to_string()))?;
        for (name, value) in headers {
            // The Host header must name the host the allowlist checked.
            if name.eq_ignore_ascii_case("host") {
                return Err(WsError::Invalid(
                    "the host header is set from the URL".into(),
                ));
            }
            let name = tungstenite::http::HeaderName::from_bytes(name.as_bytes())
                .map_err(|e| WsError::Invalid(format!("header {name:?}: {e}")))?;
            let value = tungstenite::http::HeaderValue::from_str(value)
                .map_err(|e| WsError::Invalid(format!("header {name}: {e}")))?;
            request.headers_mut().insert(name, value);
        }

        let deadline = Instant::now() + timeout;
        let addrs = parsed
            .socket_addrs(|| None)
            .map_err(|e| WsError::Transport(format!("{url}: {e}")))?;
        let mut last = None;
        let mut stream = None;
        for addr in addrs {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match TcpStream::connect_timeout(&addr, left) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last = Some(e),
            }
        }
        let stream = stream.ok_or_else(|| {
            WsError::Transport(match last {
                Some(e) => format!("{url}: {e}"),
                None => format!("{url}: timed out"),
            })
        })?;
        let left = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        let io = |e: std::io::Error| WsError::Transport(e.to_string());
        stream.set_read_timeout(Some(left)).map_err(io)?;
        stream.set_write_timeout(Some(left)).map_err(io)?;
        let _ = stream.set_nodelay(true);

        if parsed.scheme() == "wss" {
            install_ring_provider();
        }
        let config = WebSocketConfig::default()
            .read_buffer_size(32 * 1024)
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let (socket, _response) =
            tungstenite::client_tls_with_config(request, stream, Some(config), None).map_err(
                |e| match e {
                    tungstenite::HandshakeError::Interrupted(_) => {
                        WsError::Transport(format!("{url}: handshake timed out"))
                    }
                    tungstenite::HandshakeError::Failure(e) => {
                        WsError::Transport(format!("{url}: {e}"))
                    }
                },
            )?;
        let handle = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        self.conns.insert(handle, socket);
        Ok(handle)
    }

    pub fn send_text(&mut self, handle: u32, text: &str) -> Result<(), WsError> {
        self.send(handle, Message::text(text))
    }

    pub fn send_binary(&mut self, handle: u32, bytes: &[u8]) -> Result<(), WsError> {
        self.send(handle, Message::binary(bytes.to_vec()))
    }

    fn send(&mut self, handle: u32, message: Message) -> Result<(), WsError> {
        let socket = self
            .conns
            .get_mut(&handle)
            .ok_or(WsError::BadHandle(handle))?;
        if let Err(e) = socket.send(message) {
            if is_timeout(&e) {
                return Err(WsError::Transport("send timed out".into()));
            }
            self.conns.remove(&handle);
            return Err(WsError::Transport(e.to_string()));
        }
        Ok(())
    }

    /// The next text or binary message that arrives within `timeout`; `Ok(None)` when none
    /// does. Pings are answered on the way. A close ends the connection and frees the handle.
    pub fn recv(&mut self, handle: u32, timeout: Duration) -> Result<Option<WsMessage>, WsError> {
        let socket = self
            .conns
            .get_mut(&handle)
            .ok_or(WsError::BadHandle(handle))?;
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1));
            set_read_timeout(socket, left);
            let got = socket.read();
            match got {
                Ok(Message::Text(t)) => return Ok(Some(WsMessage::Text(t.as_str().to_owned()))),
                Ok(Message::Binary(b)) => return Ok(Some(WsMessage::Binary(b.to_vec()))),
                Ok(Message::Close(frame)) => {
                    // Let tungstenite answer the close, then free the handle.
                    let _ = socket.flush();
                    self.conns.remove(&handle);
                    let (code, reason) = match frame {
                        Some(f) => (Some(u16::from(f.code)), f.reason.as_str().to_owned()),
                        None => (None, String::new()),
                    };
                    return Ok(Some(WsMessage::Closed { code, reason }));
                }
                Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => {
                    // tungstenite queued the pong; flushing sends it.
                    let _ = socket.flush();
                }
                Err(e) if is_timeout(&e) => return Ok(None),
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                    self.conns.remove(&handle);
                    return Ok(Some(WsMessage::Closed {
                        code: None,
                        reason: String::new(),
                    }));
                }
                Err(e) => {
                    self.conns.remove(&handle);
                    return Err(WsError::Transport(e.to_string()));
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    /// Sends a close (best effort) and frees the handle. False when it was not open.
    pub fn close(&mut self, handle: u32) -> bool {
        match self.conns.remove(&handle) {
            Some(socket) => {
                close_quietly(socket);
                true
            }
            None => false,
        }
    }

    pub fn is_open(&self, handle: u32) -> bool {
        self.conns.contains_key(&handle)
    }

    pub fn open_count(&self) -> usize {
        self.conns.len()
    }

    pub fn close_all(&mut self) {
        for (_, socket) in std::mem::take(&mut self.conns) {
            close_quietly(socket);
        }
    }
}

impl Drop for WsPool {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// Makes ring the process-wide rustls provider unless one is installed already. marin builds
/// with ring only (no aws-lc, decisions.tsv #49), which rustls marks deprecated for lacking
/// post-quantum key exchange; ureq uses the same provider.
#[allow(deprecated)]
fn install_ring_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn tcp(socket: &mut Socket) -> Option<&mut TcpStream> {
    match socket.get_mut() {
        MaybeTlsStream::Plain(s) => Some(s),
        MaybeTlsStream::Rustls(s) => Some(s.get_mut()),
        #[allow(unreachable_patterns)]
        _ => None,
    }
}

fn set_read_timeout(socket: &mut Socket, timeout: Duration) {
    if let Some(s) = tcp(socket) {
        let _ = s.set_read_timeout(Some(timeout));
    }
}

fn close_quietly(mut socket: Socket) {
    if let Some(s) = tcp(&mut socket) {
        let _ = s.set_write_timeout(Some(Duration::from_millis(200)));
        let _ = s.set_read_timeout(Some(Duration::from_millis(50)));
    }
    if socket.close(None).is_ok() {
        let _ = socket.flush();
    }
    if let Some(s) = tcp(&mut socket) {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}

fn is_timeout(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if matches!(
        io.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn pool(hosts: &[&str]) -> WsPool {
        WsPool::new(
            hosts
                .iter()
                .map(|h| HostPattern::parse(h).unwrap())
                .collect(),
        )
    }

    #[test]
    fn echoes_text_and_binary_and_reports_the_close() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            ws.send(Message::Ping(vec![1].into())).unwrap();
            let mut echoed = 0;
            while echoed < 2 {
                let m = ws.read().unwrap();
                if m.is_text() || m.is_binary() {
                    ws.send(m).unwrap();
                    echoed += 1;
                }
            }
            ws.close(Some(tungstenite::protocol::CloseFrame {
                code: tungstenite::protocol::frame::coding::CloseCode::Normal,
                reason: "bye".into(),
            }))
            .unwrap();
            while ws.read().is_ok() {}
        });
        let mut p = pool(&["127.0.0.1"]);
        let h = p
            .connect(
                &format!("ws://127.0.0.1:{port}/x"),
                &[],
                Duration::from_secs(2),
            )
            .unwrap();
        p.send_text(h, "hi").unwrap();
        assert_eq!(
            p.recv(h, Duration::from_secs(2)).unwrap(),
            Some(WsMessage::Text("hi".into()))
        );
        p.send_binary(h, &[1, 2]).unwrap();
        assert_eq!(
            p.recv(h, Duration::from_secs(2)).unwrap(),
            Some(WsMessage::Binary(vec![1, 2]))
        );
        assert_eq!(
            p.recv(h, Duration::from_secs(2)).unwrap(),
            Some(WsMessage::Closed {
                code: Some(1000),
                reason: "bye".into()
            })
        );
        assert!(!p.is_open(h));
    }

    #[test]
    fn unlisted_hosts_bad_schemes_and_host_headers_are_refused() {
        let mut p = pool(&["127.0.0.1:9"]);
        let t = Duration::from_millis(100);
        assert_eq!(
            p.connect("ws://127.0.0.2:9/", &[], t),
            Err(WsError::Denied("127.0.0.2:9".into()))
        );
        assert!(matches!(
            p.connect("http://127.0.0.1:9/", &[], t),
            Err(WsError::Invalid(_))
        ));
        assert!(matches!(
            p.connect("ws://127.0.0.1:9/", &[("Host".into(), "evil".into())], t),
            Err(WsError::Invalid(_))
        ));
        assert_eq!(p.recv(42, t), Err(WsError::BadHandle(42)));
    }
}
